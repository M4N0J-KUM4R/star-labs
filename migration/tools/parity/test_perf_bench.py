#!/usr/bin/env python3
"""Regression tests for perf_bench.py's measurement core.

The benchmark must count only correct responses, attribute answers to
backends through the `x-star-edge-backend` header, bucket every failure
mode on its own, and compute the percentiles by one fixed definition.
These tests pin all of that without needing the port, a database, or a
Rails instance.

The staging-safe lane gets the same treatment plus its own rules: it
measures a protected staging endpoint without disclosing it, and it
refuses a run whose measured requests were not all correct. Its tests
use a scripted opener instead of the network: no request leaves the
process.

Run from migration/tools/parity:
    python3 -m unittest -v test_perf_bench
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import re
import ssl
import sys
import tempfile
import time
import unittest
import urllib.error
from pathlib import Path
from unittest import mock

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


class FakeHeaders:
    """Headers that behave like the ones urllib hands back."""

    def __init__(self, items):
        self._items = dict(items)

    def items(self):
        return list(self._items.items())


class FakeResponse:
    """A response the scripted opener hands back."""

    def __init__(self, status, headers, body):
        self.status = status
        self.headers = FakeHeaders(headers)
        self._body = body

    def read(self):
        return self._body

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


class FakeOpener:
    """An opener that answers from a script instead of the network.

    The staging-safe tests never make a request: the tool is handed this
    opener, and the opener records what it was asked for.
    """

    def __init__(self, status=200, headers=None, body=None, error=None,
                 delay=0.001):
        self.status = status
        self.headers = dict(headers or {})
        self.body = OK_BODY.encode() if body is None else body
        self.error = error
        self.delay = delay
        self.requests = []

    def open(self, request, timeout=None):
        self.requests.append(request)
        if self.delay:
            time.sleep(self.delay)
        if self.error is not None:
            raise self.error
        return FakeResponse(self.status, self.headers, self.body)


class FakePgSampler:
    """A load sampler that records the URL and reports it unreachable."""

    seen: list = []

    def __init__(self, database_url, interval=0.25):
        FakePgSampler.seen.append(database_url)

    def start(self):
        return None

    def stop(self):
        return {"available": False, "samples": 0, "reason": "not reachable"}


@contextlib.contextmanager
def perf_environment(**values):
    """Only the given STAR_PERF_* variables are set for one run."""
    keys = (pb.STAR_PERF_TARGET_URL_ENV, pb.STAR_PERF_TOKEN_ENV,
            pb.STAR_PERF_APPROVED_HOST_ENV)
    saved = {key: os.environ.pop(key, None) for key in keys}
    for key, value in values.items():
        if value is not None:
            os.environ[key] = value
    try:
        yield
    finally:
        for key, value in saved.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value


class StagingSafeMode(unittest.TestCase):
    """The staging-safe lane: measured without disclosing, or refused."""

    TARGET = "https://staging-secret-host.example:8443"
    TOKEN = "tok-TEST-abc123"
    APPROVED_HOST = "staging-secret-host.example"

    def _run(self, opener, out_dir, env=None, argv=None, inject=True):
        """Run the staging-safe lane and return (exit code, stdout, stderr)."""
        environment = env if env is not None else {
            pb.STAR_PERF_TARGET_URL_ENV: self.TARGET,
            pb.STAR_PERF_TOKEN_ENV: self.TOKEN,
            pb.STAR_PERF_APPROVED_HOST_ENV: self.APPROVED_HOST,
        }
        arguments = argv or [
            "staging-safe", "--label", "staging_rust",
            "--expected-backend", "rust", "--out-dir", str(out_dir),
            "--concurrency", "1", "--warmup", "1", "--duration", "0.05",
            "--repeats", "1",
        ]
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            with perf_environment(**environment):
                code = pb.main(arguments,
                               opener=opener if inject else None)
        return code, stdout.getvalue(), stderr.getvalue()

    def _summary(self, out_dir):
        return json.loads((out_dir / "staging_rust.json").read_text(encoding="utf-8"))

    def test_all_correct_requests_succeed(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            code, _, _ = self._run(opener, Path(tmp))
            self.assertEqual(code, 0)
            summary = self._summary(Path(tmp))
            self.assertEqual(summary["failures"], [])
            self.assertEqual(summary["correct"], summary["sent"])
            self.assertGreater(summary["sent"], 0)

    def test_wrong_backend_is_refused(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "canvas"})
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr = self._run(opener, Path(tmp))
            self.assertEqual(code, 3)
            summary = self._summary(Path(tmp))
            self.assertGreater(summary["wrong_backend"], 0)
            self.assertTrue(any("wrong backend" in reason
                                for reason in summary["failures"]))
            self.assertIn("wrong backend", stderr)

    def test_incorrect_response_is_refused(self):
        opener = FakeOpener(status=500, body=b"")
        with tempfile.TemporaryDirectory() as tmp:
            code, _, _ = self._run(opener, Path(tmp))
            self.assertEqual(code, 3)
            summary = self._summary(Path(tmp))
            self.assertEqual(summary["correct"], 0)
            self.assertGreater(summary["status_err"], 0)
            self.assertTrue(any("not correct" in reason
                                for reason in summary["failures"]))

    def test_redirect_is_refused_and_never_followed(self):
        error = urllib.error.HTTPError(
            "https://staging-secret-host.example:8443/api/v1/courses", 302,
            "Found", FakeHeaders({"Location": "https://elsewhere.example/"}),
            io.BytesIO(b""))
        opener = FakeOpener(error=error)
        with tempfile.TemporaryDirectory() as tmp:
            code, _, _ = self._run(opener, Path(tmp))
            self.assertEqual(code, 3)
            summary = self._summary(Path(tmp))
            self.assertEqual(summary["correct"], 0)
            # the location was never requested: the opener saw only the
            # listing request itself
            for request in opener.requests:
                self.assertNotIn("elsewhere.example", request.full_url)
        # and the opener the lane builds refuses a redirect outright
        self.assertIsNone(pb.RefuseRedirect().redirect_request(
            None, None, 302, "Found", {}, "https://elsewhere.example/"))

    def test_staging_safe_uses_the_redirect_refusing_opener(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(pb, "strict_opener",
                                   return_value=opener) as refusing:
                code, _, _ = self._run(opener, Path(tmp), inject=False)
            self.assertEqual(code, 0)
            self.assertTrue(refusing.called)
            self.assertTrue(opener.requests)

    def test_diagnostic_bench_keeps_its_own_opener(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(pb, "strict_opener",
                                   return_value=opener) as refusing:
                stdout = io.StringIO()
                with contextlib.redirect_stdout(stdout):
                    code = pb.main([
                        "bench", "--url", "http://127.0.0.1:9/diag",
                        "--token", "diag-token", "--label", "diag",
                        "--out-dir", tmp, "--concurrency", "1", "--warmup", "0",
                        "--duration", "0.02", "--repeats", "1",
                    ], opener=opener)
            self.assertEqual(code, 0)
            self.assertFalse(refusing.called)

    def test_nothing_discloses_the_endpoint_the_credential_or_the_database(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        FakePgSampler.seen = []
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            with mock.patch.object(pb, "PgLoadSampler", FakePgSampler):
                code, stdout, stderr = self._run(opener, out_dir)
            self.assertEqual(code, 0)
            # this lane contacts no database at all
            self.assertEqual(FakePgSampler.seen, [])
            published = stdout + stderr
            published += (out_dir / "staging_rust.json").read_text(encoding="utf-8")
            published += (out_dir / "summary.csv").read_text(encoding="utf-8")
            for raw in out_dir.glob("*.jsonl"):
                published += raw.read_text(encoding="utf-8")
            for secret in (self.TARGET, self.TOKEN, "staging-secret-host",
                           "tok-SECRET"):
                self.assertNotIn(secret, published)

    def test_the_load_numbers_are_reported_unavailable_not_sampled(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            self._run(opener, Path(tmp))
            summary = self._summary(Path(tmp))
            self.assertFalse(summary["pg_available"])
            self.assertFalse(summary["pg"]["available"])
            self.assertEqual(summary["pg"]["samples"], 0)
            self.assertIn("reason", summary["pg"])

    def test_an_unknown_response_backend_is_never_published(self):
        opaque = "opaque-9f3a2b7c-value"
        opener = FakeOpener(headers={pb.BACKEND_HEADER: opaque})
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, stdout, stderr = self._run(opener, out_dir)
            # the value is not a known backend label, so the run is refused
            self.assertEqual(code, 3)
            published = stdout + stderr
            published += (out_dir / "staging_rust.json").read_text(encoding="utf-8")
            for raw in out_dir.glob("*.jsonl"):
                published += raw.read_text(encoding="utf-8")
            self.assertNotIn(opaque, published)
            self.assertIn(pb.UNRECOGNIZED_BACKEND, published)

    def test_an_absent_approved_host_is_refused_before_any_request(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr = self._run(opener, Path(tmp), env={
                pb.STAR_PERF_TARGET_URL_ENV: self.TARGET,
                pb.STAR_PERF_TOKEN_ENV: self.TOKEN,
                pb.STAR_PERF_APPROVED_HOST_ENV: None,
            })
            self.assertEqual(code, 4)
            self.assertIn(pb.STAR_PERF_APPROVED_HOST_ENV, stderr)
            self.assertEqual(opener.requests, [])

    def test_a_mismatched_approved_host_is_refused_before_any_request(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr = self._run(opener, Path(tmp), env={
                pb.STAR_PERF_TARGET_URL_ENV: self.TARGET,
                pb.STAR_PERF_TOKEN_ENV: self.TOKEN,
                pb.STAR_PERF_APPROVED_HOST_ENV: "other-host.example",
            })
            self.assertEqual(code, 4)
            self.assertIn("approved host", stderr)
            self.assertEqual(opener.requests, [])

    def test_loopback_needs_the_owners_explicit_approval(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr = self._run(opener, Path(tmp), env={
                pb.STAR_PERF_TARGET_URL_ENV: "http://127.0.0.1:8099",
                pb.STAR_PERF_TOKEN_ENV: self.TOKEN,
                pb.STAR_PERF_APPROVED_HOST_ENV: None,
            })
            self.assertEqual(code, 4)
            self.assertEqual(opener.requests, [])
        with tempfile.TemporaryDirectory() as tmp:
            code, _, _ = self._run(opener, Path(tmp), env={
                pb.STAR_PERF_TARGET_URL_ENV: "http://127.0.0.1:8099",
                pb.STAR_PERF_TOKEN_ENV: self.TOKEN,
                pb.STAR_PERF_APPROVED_HOST_ENV: "127.0.0.1",
            })
            self.assertEqual(code, 0)

    def test_the_expected_backend_must_be_an_allowed_label(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr = self._run(opener, Path(tmp), argv=[
                "staging-safe", "--label", "staging_rust",
                "--expected-backend", "nginx", "--out-dir", str(tmp),
                "--concurrency", "1", "--warmup", "1", "--duration", "0.05",
                "--repeats", "1",
            ])
            self.assertEqual(code, 4)
            self.assertIn("--expected-backend", stderr)
            self.assertEqual(opener.requests, [])

    def test_the_summary_records_a_placeholder_instead_of_the_url(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            self._run(opener, Path(tmp))
            summary = self._summary(Path(tmp))
            self.assertEqual(summary["url"], pb.REDACTED)
            self.assertEqual(summary["mode"], "staging-safe")
            self.assertNotIn(self.TARGET, json.dumps(summary))
            # the recorded command names the environment, not the endpoint
            self.assertIn(pb.STAR_PERF_TARGET_URL_ENV, summary["commands"][1])
            self.assertNotIn(self.TARGET, " ".join(summary["commands"]))

    def test_cpu_and_rss_stay_unavailable_rather_than_invented(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            self._run(opener, Path(tmp))
            summary = self._summary(Path(tmp))
            self.assertIsNone(summary["server_cpu_s_total"])
            self.assertIsNone(summary["server_peak_rss_mb"])
            self.assertIsNone(summary["cpu_s_per_1k_correct"])

    def test_missing_inputs_are_refused_without_repeating_them(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            code, stdout, stderr = self._run(opener, Path(tmp), env={
                pb.STAR_PERF_TARGET_URL_ENV: None,
                pb.STAR_PERF_TOKEN_ENV: None,
                pb.STAR_PERF_APPROVED_HOST_ENV: self.APPROVED_HOST,
            })
            self.assertEqual(code, 4)
            self.assertIn(pb.STAR_PERF_TARGET_URL_ENV, stderr)
            self.assertNotIn(self.TOKEN, stdout + stderr)
            self.assertEqual(opener.requests, [])

    def test_a_production_host_is_refused(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr = self._run(opener, Path(tmp), env={
                pb.STAR_PERF_TARGET_URL_ENV: "https://www.instructure.com",
                pb.STAR_PERF_TOKEN_ENV: self.TOKEN,
                pb.STAR_PERF_APPROVED_HOST_ENV: "www.instructure.com",
            })
            self.assertEqual(code, 4)
            self.assertIn("production", stderr)
            self.assertEqual(opener.requests, [])

    def test_a_plain_http_target_is_refused(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr = self._run(opener, Path(tmp), env={
                pb.STAR_PERF_TARGET_URL_ENV: "http://staging-secret-host.example",
                pb.STAR_PERF_TOKEN_ENV: self.TOKEN,
                pb.STAR_PERF_APPROVED_HOST_ENV: self.APPROVED_HOST,
            })
            self.assertEqual(code, 4)
            self.assertIn("HTTPS", stderr)
            self.assertEqual(opener.requests, [])


class DiagnosticModeUnchanged(unittest.TestCase):
    """The diagnostic lane keeps publishing its URL and its command."""

    def test_diagnostic_summary_still_carries_the_url(self):
        opener = FakeOpener(headers={pb.BACKEND_HEADER: "rust"})
        with tempfile.TemporaryDirectory() as tmp:
            stdout = io.StringIO()
            with contextlib.redirect_stdout(stdout):
                code = pb.main([
                    "bench", "--url", "http://127.0.0.1:9/diag",
                    "--token", "diag-token", "--label", "diag",
                    "--out-dir", tmp, "--concurrency", "1", "--warmup", "0",
                    "--duration", "0.02", "--repeats", "1",
                ], opener=opener)
            self.assertEqual(code, 0)
            summary = json.loads((Path(tmp) / "diag.json").read_text(encoding="utf-8"))
            self.assertEqual(summary["url"], "http://127.0.0.1:9/diag")
            self.assertIn("http://127.0.0.1:9/diag", summary["commands"][0])
            # the diagnostic lane records the credential as an environment
            # reference, never as the value
            self.assertNotIn("diag-token", summary["commands"][0])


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


# --------------------------------------------------------------------------- #
# the PostgreSQL detail, published per repeat
# --------------------------------------------------------------------------- #

def _run_with_pg(sample, label="x", correct=100, rps=100.0, p95=5.0):
    """One repeat of a configuration with a PostgreSQL sample attached."""
    return {
        "label": label, "url": "u", "expected_backend": None,
        "repeat": 1, "sent": correct, "correct": correct,
        "wrong_backend": 0, "status_err": 0, "parse_err": 0,
        "shape_err": 0, "exc": 0, "wall_s": 1.0,
        "backend_counts": {}, "correct_rps": rps,
        "latency_ms_correct": {"p50": 1.0, "p95": p95, "p99": p95,
                               "max": p95, "n": correct},
        "client_cpu_s": 0.0, "server_cpu_s": 1.0,
        "server_peak_rss_mb": 50.0, "cpu_s_per_1k_correct": None,
        "pg": sample,
    }


class PgDetailPublished(unittest.TestCase):
    """The per-repeat PostgreSQL samples reach the published artifacts."""

    SAMPLE = {"available": True, "samples": 40, "numbackends_max": 7,
              "xact_commit_per_s": 12.5, "xact_rollback_per_s": 0.25,
              "tup_returned_per_s": 300.0}

    def test_every_repeat_keeps_its_own_sample(self):
        runs = [_run_with_pg(self.SAMPLE), _run_with_pg(self.SAMPLE)]
        summary = pb.summarize(runs)
        self.assertEqual(len(summary["pg"]), 2)
        self.assertEqual(summary["pg"][0]["xact_commit_per_s"], 12.5)
        self.assertEqual(summary["pg"][0]["numbackends_max"], 7)
        self.assertTrue(summary["pg_available"])

    def test_a_repeat_that_sampled_nothing_is_null_not_zero(self):
        runs = [_run_with_pg(self.SAMPLE), _run_with_pg(None)]
        summary = pb.summarize(runs)
        self.assertIsNone(summary["pg"][1])
        self.assertFalse(summary["pg_available"])
        self.assertIn("pg_reason", summary)

    def test_an_unreachable_database_is_unavailable_with_its_reason(self):
        sample = {"available": False, "samples": 0,
                  "reason": "connect failed: OperationalError"}
        summary = pb.summarize([_run_with_pg(sample)])
        self.assertFalse(summary["pg_available"])
        self.assertEqual(summary["pg_reason"], "connect failed: OperationalError")

    def test_the_csv_carries_the_load_numbers(self):
        with tempfile.TemporaryDirectory() as tmp:
            csv_path = Path(tmp) / "summary.csv"
            pb.write_summary_csv(csv_path, pb.summarize([_run_with_pg(self.SAMPLE)]))
            row = csv_path.read_text(encoding="utf-8").splitlines()[1]
            self.assertIn("12.5", row)
            self.assertIn("300.0", row)

    def test_the_csv_leaves_an_unmeasured_load_empty_not_zero(self):
        with tempfile.TemporaryDirectory() as tmp:
            csv_path = Path(tmp) / "summary.csv"
            summary = pb.summarize([_run_with_pg(None)])
            pb.write_summary_csv(csv_path, summary)
            row = csv_path.read_text(encoding="utf-8").splitlines()[1]
            cells = row.split(",")
            column = pb.SUMMARY_CSV_COLUMNS.index("pg_xact_commit_per_s")
            self.assertEqual(cells[column], "")
            self.assertNotEqual(cells[column], "0")


# --------------------------------------------------------------------------- #
# the compare mode: two tiers of one listing through one front edge
# --------------------------------------------------------------------------- #

class FakeEdge:
    """An edge that answers from a script instead of a port.

    The compare driver is handed this edge in place of the real one, so
    the tests need no nginx binary, no listener and no network. The
    reload flips the backend the scripted opener answers with, exactly
    as reloading the real edge flips the allowlist it serves.
    """

    last = None

    def __init__(self, nginx, prefix, conf, port):
        self.url = "http://127.0.0.1:%d" % port
        self.backend = "canvas"
        self.stamp = True
        self.reloads = 0
        FakeEdge.last = self

    def reload(self):
        self.reloads += 1
        self.backend = "rust" if self.reloads >= 2 else "canvas"

    def master_pid(self):
        return None

    def stop(self):
        pass


class RoutingOpener:
    """An opener that answers the edge and the upstreams from a script.

    The Rails upstream answers on its own address; every other address
    is the edge, and the edge answers with whatever backend it is
    currently serving.
    """

    def __init__(self, rails_url=None, rails_error=None, delay=0.001):
        self.rails_url = rails_url
        self.rails_error = rails_error
        self.delay = delay
        self.requests = []

    def open(self, request, timeout=None):
        url = request.full_url
        self.requests.append(url)
        if self.delay:
            time.sleep(self.delay)
        if self.rails_url and url.startswith(self.rails_url):
            if self.rails_error is not None:
                raise self.rails_error
            return FakeResponse(200, {pb.BACKEND_HEADER: "canvas"},
                                OK_BODY.encode())
        edge = FakeEdge.last
        if edge is None or not edge.stamp:
            return FakeResponse(200, {}, OK_BODY.encode())
        return FakeResponse(200, {pb.BACKEND_HEADER: edge.backend},
                            OK_BODY.encode())


class CompareVerdicts(unittest.TestCase):
    """What a tier's own answers say about the tier."""

    def _tier(self, **overrides):
        tier = {"expected_backend": "canvas", "sent": 10, "correct": 10,
                "wrong_backend": 0, "backend_counts": {"canvas": 10}}
        tier.update(overrides)
        return tier

    def test_a_matching_tier_is_usable(self):
        verdict = pb.tier_verdict(self._tier())
        self.assertEqual(verdict["status"], "ok")
        self.assertEqual(verdict["failures"], [])

    def test_a_wrong_backend_answer_fails_the_tier(self):
        verdict = pb.tier_verdict(self._tier(
            correct=0, wrong_backend=10, backend_counts={"rust": 10}))
        self.assertEqual(verdict["status"], "failed")
        self.assertTrue(any("wrong backend" in reason
                            for reason in verdict["failures"]))

    def test_a_missing_backend_is_unavailable_and_never_a_pass(self):
        verdict = pb.tier_verdict(self._tier(
            correct=0, wrong_backend=10, backend_counts={"none": 10}))
        self.assertEqual(verdict["status"], "unavailable")
        self.assertNotEqual(verdict["status"], "ok")
        self.assertTrue(any("attributed" in reason
                            for reason in verdict["failures"]))

    def test_a_tier_with_no_request_is_unavailable(self):
        verdict = pb.tier_verdict(self._tier(sent=0, correct=0,
                                             backend_counts={}))
        self.assertEqual(verdict["status"], "unavailable")

    def test_an_incorrect_answer_fails_the_tier(self):
        verdict = pb.tier_verdict(self._tier(correct=8))
        self.assertEqual(verdict["status"], "failed")


class CompareDelta(unittest.TestCase):
    """The difference between two tiers, and the absence of one."""

    def _tier(self, **overrides):
        tier = {"p50_ms": 10.0, "p95_ms": 20.0, "p99_ms": 30.0,
                "max_ms": 40.0, "correct_rps_mean": 100.0,
                "correct_rps_min": 90.0, "correct_rps_max": 110.0,
                "server_cpu_s_total": 2.0, "cpu_s_per_1k_correct": 20.0,
                "server_peak_rss_mb": 50.0}
        tier.update(overrides)
        return tier

    def test_a_matching_pair_produces_a_delta(self):
        delta = pb.compare_delta(self._tier(), self._tier(p95_ms=10.0))
        self.assertEqual(delta["definition"], "rust - canvas")
        self.assertEqual(delta["metrics"]["p95_ms"]["delta"], -10.0)
        self.assertEqual(delta["metrics"]["p95_ms"]["percent"], -50.0)
        self.assertTrue(delta["metrics"]["p95_ms"]["lower_is_better"])
        self.assertFalse(delta["metrics"]["correct_rps_mean"]["lower_is_better"])

    def test_a_metric_one_side_could_not_measure_has_no_delta(self):
        delta = pb.compare_delta(self._tier(), self._tier(server_cpu_s_total=None))
        entry = delta["metrics"]["server_cpu_s_total"]
        self.assertIsNone(entry["delta"])
        self.assertIsNone(entry["percent"])
        self.assertIn("rust", entry["reason"])


class CompareFootprint(unittest.TestCase):
    """The footprint of the whole edge with both stacks up."""

    def test_the_sampler_sums_the_processes_it_read(self):
        readings = {10: (1.0, 8 * 2 ** 20), 11: (2.0, 16 * 2 ** 20)}
        sampler = pb.ProcessSetSampler([10, 11],
                                       reader=lambda pid: readings[pid])
        sampler.start()
        readings[10] = (1.5, 8 * 2 ** 20)
        readings[11] = (2.25, 16 * 2 ** 20)
        sample = sampler.stop()
        self.assertTrue(sample["available"])
        self.assertEqual(sample["cpu_s_total"], 0.75)
        self.assertEqual(sample["peak_rss_mb_total"], 24.0)
        self.assertEqual(len(sample["processes"]), 2)

    def test_the_combined_row_sums_the_sampled_processes(self):
        sample = {"available": True, "pids": [10, 11],
                  "cpu_s_total": 3.0, "peak_rss_mb_total": 70.0,
                  "processes": {"10": {"available": True, "cpu_s": 1.0,
                                       "peak_rss_mb": 20.0},
                                "11": {"available": True, "cpu_s": 2.0,
                                       "peak_rss_mb": 50.0}}}
        components = {"nginx_master": {"measured": True, "pids": [10]},
                      "rails": {"measured": True, "pids": [11]}}
        footprint = pb.combined_footprint(sample, "rust-tier", 150, components)
        self.assertEqual(footprint["label"], "combined_edge_rails_rust")
        self.assertEqual(footprint["window"], "rust-tier")
        self.assertTrue(footprint["available"])
        self.assertEqual(footprint["cpu_s_total"], 3.0)
        self.assertEqual(footprint["peak_rss_mb_total"], 70.0)
        self.assertEqual(footprint["cpu_s_per_1k_correct"], 20.0)

    def test_a_stack_part_that_is_not_here_leaves_the_total_unavailable(self):
        sample = {"available": True, "pids": [10], "cpu_s_total": 1.0,
                  "peak_rss_mb_total": 20.0, "processes": {}}
        components = {"nginx_master": {"measured": True, "pids": [10]},
                      "rails": {"measured": False, "pids": [],
                                "reason": "the Rails instance is not a process "
                                          "on this host"}}
        footprint = pb.combined_footprint(sample, "rust-tier", 100, components)
        self.assertFalse(footprint["available"])
        self.assertIsNone(footprint["cpu_s_total"])
        self.assertIsNone(footprint["peak_rss_mb_total"])
        self.assertIsNone(footprint["cpu_s_per_1k_correct"])
        self.assertIn("rails", footprint["reason"])

    def test_a_process_that_could_not_be_read_leaves_the_total_unavailable(self):
        def reader(pid):
            if pid == 11:
                raise OSError("no such process")
            return (1.0, 4 * 2 ** 20)
        sampler = pb.ProcessSetSampler([10, 11], reader=reader)
        sampler.start()
        sample = sampler.stop()
        self.assertFalse(sample["available"])
        self.assertIsNone(sample["cpu_s_total"])
        self.assertIsNone(sample["peak_rss_mb_total"])
        footprint = pb.combined_footprint(sample, "rust-tier", 100, {})
        self.assertFalse(footprint["available"])
        self.assertIsNone(footprint["cpu_s_per_1k_correct"])
        self.assertIn("reason", footprint)


class CompareEdgeRendering(unittest.TestCase):
    """The driver renders the shipped configuration, or refuses to run."""

    def _replacements(self):
        return pb.edge_replacements(Path("/tmp/star-edge-compare"), 18081,
                                    "127.0.0.1:1", "127.0.0.1:2")

    def test_every_substituted_literal_appears_exactly_once(self):
        shipped = pb.SHIPPED_CONF.read_text(encoding="utf-8")
        for literal in self._replacements():
            self.assertEqual(shipped.count(literal), 1, literal)

    def test_the_rendered_configuration_is_the_shipped_one(self):
        shipped = pb.SHIPPED_CONF.read_text(encoding="utf-8")
        replacements = self._replacements()
        rendered = pb.render_edge_conf(shipped, replacements)
        self.assertNotEqual(rendered, shipped)
        for literal, value in replacements.items():
            self.assertNotIn(literal, rendered)
            self.assertIn(value, rendered)

    def test_a_drifted_configuration_refuses_to_render(self):
        # A literal that appears twice would be substituted twice, and one
        # that is gone means the shipped file changed: either way the
        # driver refuses rather than rendering something else.
        with self.assertRaises(pb.CompareRefusal):
            pb.render_edge_conf("listen 8081;\nlisten 8081;\n",
                                {"listen 8081;": "listen 1;"})
        with self.assertRaises(pb.CompareRefusal):
            pb.render_edge_conf("listen 8081;\n",
                                {"not in the file at all;": "x"})

    def test_the_rails_tier_enables_nothing_and_the_rust_tier_one_pair(self):
        canvas = pb.tier_allowlist("canvas")
        rust = pb.tier_allowlist("rust")
        self.assertEqual(pb.active_map_entries(canvas), [])
        self.assertEqual(pb.active_map_entries(rust), [pb.ENABLED_PAIR])
        self.assertEqual(pb.ENABLED_PAIR,
                         '"~^GET /api/v1/courses$" star_edge_rust;')


class CompareDriver(unittest.TestCase):
    """The driver end to end, against a scripted edge and opener."""

    # Both tiers are reached over the runner's loopback: that is the shape
    # a comparison needs, and the one the lane publishes.
    RAILS_URL = "http://127.0.0.1:8100"
    RUST_URL = "http://127.0.0.1:8099"
    TOKEN = "tok-COMPARE-987"

    def _run(self, opener, out_dir, argv=None):
        arguments = argv or [
            "compare", "--rails-upstream", self.RAILS_URL,
            "--rust-upstream", self.RUST_URL, "--token", self.TOKEN,
            "--parity-report", str(self._parity(out_dir)),
            "--out-dir", str(out_dir), "--concurrency", "1", "--warmup", "1",
            "--duration", "0.2", "--repeats", "1", "--timeout", "1",
        ]
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            with mock.patch.object(pb, "Edge", FakeEdge):
                code = pb.main(arguments, opener=opener)
        return code, stdout.getvalue(), stderr.getvalue()

    def _parity(self, out_dir):
        """The live parity verdict a comparison is measured under."""
        out_dir = Path(out_dir)
        out_dir.mkdir(parents=True, exist_ok=True)
        path = out_dir / "parity.json"
        path.write_text(json.dumps(oracle_parity_report()), encoding="utf-8")
        return path

    def _published(self, out_dir):
        published = ""
        for path in sorted(Path(out_dir).iterdir()):
            published += path.read_text(encoding="utf-8")
        return published

    def test_a_matching_pair_of_tiers_produces_a_delta(self):
        opener = RoutingOpener(rails_url=self.RAILS_URL)
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, _ = self._run(opener, out_dir)
            self.assertEqual(code, 0)
            payload = json.loads((out_dir / "compare.json").read_text(
                encoding="utf-8"))
            self.assertEqual(payload["verdict"], "complete")
            self.assertEqual(payload["delta"]["status"], "complete")
            self.assertIn("p95_ms", payload["delta"]["metrics"])
            self.assertIsNotNone(payload["delta"]["metrics"]["p95_ms"]["delta"])
            # both tiers were measured against the same edge
            tiers = payload["tiers"]
            self.assertEqual(tiers["canvas"]["status"], "ok")
            self.assertEqual(tiers["rust"]["status"], "ok")
            self.assertEqual(tiers["canvas"]["url"], tiers["rust"]["url"])

    def test_the_raw_jsonl_and_the_csv_are_published(self):
        opener = RoutingOpener(rails_url=self.RAILS_URL)
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            self._run(opener, out_dir)
            raw = sorted(path.name for path in out_dir.glob("*.jsonl"))
            self.assertEqual(raw, ["compare__canvas__r1.jsonl",
                                   "compare__rust__r1.jsonl"])
            rows = (out_dir / "summary.csv").read_text(
                encoding="utf-8").splitlines()
            labels = [row.split(",")[0] for row in rows[1:]]
            self.assertIn("compare__canvas", labels)
            self.assertIn("compare__rust", labels)
            self.assertIn("combined_edge_rails_rust", labels)

    def test_nothing_discloses_the_rails_endpoint_or_the_token(self):
        opener = RoutingOpener(rails_url=self.RAILS_URL)
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, stdout, stderr = self._run(opener, out_dir)
            self.assertEqual(code, 0)
            published = stdout + stderr + self._published(out_dir)
            for secret in (self.RAILS_URL, "127.0.0.1:8100",
                           self.TOKEN, "tok-COMPARE"):
                self.assertNotIn(secret, published)
            self.assertIn(pb.REDACTED, published)
            # the candidate's own address and the edge's own address are
            # published: they are what was measured, and the report has to
            # be able to name them.
            self.assertIn(self.RUST_URL, published)

    def test_a_tier_the_edge_does_not_serve_is_unavailable_not_a_pass(self):
        # The edge never switches to the Rust backend, so the Rust tier
        # cannot be run and the comparison is not made.
        opener = RoutingOpener(rails_url=self.RAILS_URL)

        class NeverSwitches(FakeEdge):
            def reload(self):
                self.reloads += 1
                self.backend = "canvas"

        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            arguments = [
                "compare", "--rails-upstream", self.RAILS_URL,
                "--rust-upstream", self.RUST_URL, "--token", self.TOKEN,
                "--out-dir", str(out_dir), "--concurrency", "1",
                "--warmup", "1", "--duration", "0.2", "--repeats", "1",
                "--timeout", "0.2",
            ]
            stdout, stderr = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                with mock.patch.object(pb, "Edge", NeverSwitches):
                    code = pb.main(arguments, opener=opener)
            self.assertEqual(code, 5)
            payload = json.loads((out_dir / "compare.json").read_text(
                encoding="utf-8"))
            self.assertEqual(payload["verdict"], "incomplete")
            self.assertEqual(payload["tiers"]["rust"]["status"], "unavailable")
            self.assertEqual(payload["delta"]["status"], "unavailable")
            self.assertEqual(payload["delta"]["metrics"], {})

    def test_an_unreachable_rails_instance_leaves_the_rails_tier_unavailable(self):
        opener = RoutingOpener(rails_url=self.RAILS_URL,
                               rails_error=ConnectionRefusedError("no route"))
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, _ = self._run(opener, out_dir)
            self.assertEqual(code, 5)
            payload = json.loads((out_dir / "compare.json").read_text(
                encoding="utf-8"))
            self.assertEqual(payload["tiers"]["canvas"]["status"], "unavailable")
            self.assertEqual(payload["tiers"]["rust"]["status"], "ok")
            self.assertEqual(payload["verdict"], "incomplete")

    def test_a_missing_token_is_refused_before_anything_is_started(self):
        opener = RoutingOpener(rails_url=self.RAILS_URL)
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr = self._run(opener, Path(tmp), argv=[
                "compare", "--rails-upstream", self.RAILS_URL,
                "--rust-upstream", self.RUST_URL, "--token", "",
                "--out-dir", str(Path(tmp)), "--concurrency", "1",
                "--warmup", "1", "--duration", "0.1", "--repeats", "1",
            ])
            self.assertEqual(code, 4)
            self.assertIn("token", stderr)
            self.assertEqual(opener.requests, [])

    def test_an_https_rails_instance_is_unavailable_not_refused(self):
        # The shipped edge proxies plain HTTP upstreams, so an https
        # Rails instance cannot be an upstream of it. The tier is
        # unavailable; the run itself is not refused.
        opener = RoutingOpener(rails_url=self.RAILS_URL)
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, _ = self._run(opener, out_dir, argv=[
                "compare", "--rails-upstream", "https://rails.example:8443",
                "--rust-upstream", self.RUST_URL, "--token", self.TOKEN,
                "--out-dir", str(out_dir), "--concurrency", "1",
                "--warmup", "1", "--duration", "0.2", "--repeats", "1",
                "--timeout", "1",
            ])
            self.assertEqual(code, 5)
            payload = json.loads((out_dir / "compare.json").read_text(
                encoding="utf-8"))
            self.assertEqual(payload["tiers"]["canvas"]["status"], "unavailable")
            self.assertIn("plain http", payload["rails_upstream_reason"])


# --------------------------------------------------------------------------- #
# the fairness of a comparison
# --------------------------------------------------------------------------- #

class NetworkPathClasses(unittest.TestCase):
    """The class of the host one hop names."""

    def test_a_loopback_address_is_a_loopback_hop(self):
        self.assertEqual(pb.host_path_class("127.0.0.1"), pb.PATH_LOOPBACK)
        self.assertEqual(pb.host_path_class("127.0.0.5"), pb.PATH_LOOPBACK)
        self.assertEqual(pb.host_path_class("::1"), pb.PATH_LOOPBACK)
        self.assertEqual(pb.host_path_class("localhost"), pb.PATH_LOOPBACK)

    def test_a_private_address_is_a_private_hop(self):
        self.assertEqual(pb.host_path_class("10.0.0.7"), pb.PATH_PRIVATE)
        self.assertEqual(pb.host_path_class("192.168.1.9"), pb.PATH_PRIVATE)

    def test_a_public_address_is_a_public_hop(self):
        self.assertEqual(pb.host_path_class("8.8.8.8"), pb.PATH_PUBLIC)

    def test_a_documentation_address_is_not_near(self):
        # A documentation range is not reachable and not near: it is
        # treated as public, so a comparison is never published over it.
        self.assertEqual(pb.host_path_class("203.0.113.4"), pb.PATH_PUBLIC)
        self.assertEqual(pb.host_path_class("198.51.100.4"), pb.PATH_PUBLIC)

    def test_a_name_that_cannot_be_classified_is_treated_as_public(self):
        # A host that is not provably near is not evidence that it is
        # near, and treating it as near would publish a comparison over
        # two paths that are not the same.
        self.assertEqual(pb.host_path_class("rails.example"),
                         pb.PATH_PUBLIC)
        self.assertEqual(pb.host_path_class(""), pb.PATH_PUBLIC)

    def test_a_path_names_its_hops_and_never_an_address(self):
        path = pb.tier_network_path("http://127.0.0.1:8100")
        self.assertEqual(path["hops"],
                         [{"hop": "upstream", "host_class": pb.PATH_LOOPBACK,
                           "tls": False}])
        self.assertNotIn("8100", json.dumps(path))


class NetworkPathEquivalence(unittest.TestCase):
    """When two tiers were measured over the same path."""

    def test_two_loopback_paths_are_the_same_path(self):
        left = pb.tier_network_path("http://127.0.0.1:8100")
        right = pb.tier_network_path("http://127.0.0.1:8099")
        self.assertTrue(pb.paths_equivalent(left, right))

    def test_a_loopback_path_and_a_remote_path_are_not_the_same_path(self):
        left = pb.tier_network_path("http://127.0.0.1:8100")
        right = pb.tier_network_path("http://rails.example:8100")
        self.assertFalse(pb.paths_equivalent(left, right))

    def test_a_bridged_path_is_not_the_same_path_as_a_direct_one(self):
        # The bridge is one more hop and one more transport: the request
        # leaves the runner and comes back over TLS.
        bridged = pb.tier_network_path("https://rails.example:8443",
                                      via_bridge=True)
        direct = pb.tier_network_path("http://127.0.0.1:8099")
        self.assertFalse(pb.paths_equivalent(bridged, direct))
        self.assertEqual(len(bridged["hops"]), 2)

    def test_two_bridged_paths_are_the_same_path(self):
        left = pb.tier_network_path("https://rails.example:8443",
                                    via_bridge=True)
        right = pb.tier_network_path("https://rails.example:9443",
                                     via_bridge=True)
        self.assertTrue(pb.paths_equivalent(left, right))


class ComparisonFairness(unittest.TestCase):
    """A comparison is published only when the two tiers match."""

    def _run(self, opener, out_dir, rails_url, argv_extra=None, parity=True):
        arguments = [
            "compare", "--rails-upstream", rails_url,
            "--rust-upstream", "http://127.0.0.1:8099",
            "--token", "tok-FAIR-1",
            "--out-dir", str(out_dir), "--concurrency", "1", "--warmup", "1",
            "--duration", "0.2", "--repeats", "1", "--timeout", "1",
        ]
        if parity:
            report = Path(out_dir) / "parity.json"
            report.write_text(json.dumps(oracle_parity_report()),
                              encoding="utf-8")
            arguments += ["--parity-report", str(report)]
        arguments += list(argv_extra or [])
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            with mock.patch.object(pb, "Edge", FakeEdge):
                code = pb.main(arguments, opener=opener)
        return code, stdout.getvalue(), stderr.getvalue()

    def test_a_tunnelled_rails_tier_is_not_published_as_a_comparison(self):
        # One tier over the runner's loopback and the other over a host
        # that is not on the runner: the difference between the two
        # numbers is the path's, not the applications'.
        opener = RoutingOpener(rails_url="http://rails.example:8100")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, stderr = self._run(opener, out_dir, "http://rails.example:8100")
            self.assertEqual(code, 6)
            payload = json.loads((out_dir / "compare.json").read_text(
                encoding="utf-8"))
            self.assertEqual(payload["verdict"], "not-comparable")
            self.assertFalse(payload["comparison_published"])
            self.assertEqual(payload["delta"]["status"], "not-comparable")
            self.assertEqual(payload["delta"]["metrics"], {})
            self.assertTrue(payload["not_comparable_reasons"])
            self.assertIn("no comparison", stderr)

    def test_the_published_report_names_the_path_each_tier_used(self):
        opener = RoutingOpener(rails_url="http://127.0.0.1:8100")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, _ = self._run(opener, out_dir, "http://127.0.0.1:8100")
            self.assertEqual(code, 0)
            payload = json.loads((out_dir / "compare.json").read_text(
                encoding="utf-8"))
            fairness = payload["fairness"]
            self.assertTrue(fairness["network_path"]["equivalent"])
            for tier in ("canvas", "rust"):
                hops = fairness["network_path"]["tiers"][tier]["hops"]
                self.assertEqual(len(hops), 1)
                self.assertEqual(hops[0]["host_class"], pb.PATH_LOOPBACK)
                self.assertFalse(hops[0]["tls"])
            # the same mix, the same budget, the same data
            self.assertTrue(fairness["request_mix"]["identical_for_both_tiers"])
            self.assertTrue(fairness["budget"]["identical_for_both_tiers"])
            self.assertEqual(fairness["budget"]["concurrency"], 1)
            self.assertTrue(fairness["data"]["identical_for_both_tiers"])

    def test_without_a_parity_verdict_no_comparison_is_published(self):
        opener = RoutingOpener(rails_url="http://127.0.0.1:8100")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, _ = self._run(opener, out_dir, "http://127.0.0.1:8100",
                                   parity=False)
            self.assertEqual(code, 6)
            payload = json.loads((out_dir / "compare.json").read_text(
                encoding="utf-8"))
            self.assertEqual(payload["verdict"], "not-comparable")
            self.assertFalse(payload["fairness"]["data"]["identical_for_both_tiers"])
            self.assertTrue(any("parity" in reason
                                for reason in payload["not_comparable_reasons"]))

    def test_two_tiers_with_one_address_are_refused(self):
        # Two tiers with one address are one backend: the edge would route
        # both of them to it, and the run would measure one application
        # twice.
        opener = RoutingOpener(rails_url="http://127.0.0.1:8099")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, stderr = self._run(opener, out_dir, "http://127.0.0.1:8099")
            self.assertEqual(code, 4)
            self.assertIn("same backend address", stderr)

    def test_a_rails_tier_on_the_shipped_candidate_address_is_refused(self):
        # The shipped configuration names 127.0.0.1:8080 as the candidate's
        # own upstream. A Rails tier on that address would be substituted
        # into the configuration twice, and the two tiers would end up
        # pointing at one backend: the run refuses before it renders.
        opener = RoutingOpener(rails_url="http://127.0.0.1:8080")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, stderr = self._run(opener, out_dir, "http://127.0.0.1:8080")
            self.assertEqual(code, 4)
            self.assertIn("drifted", stderr)

    def test_a_parity_report_that_is_not_a_verdict_is_refused(self):
        opener = RoutingOpener(rails_url="http://127.0.0.1:8100")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            report = out_dir / "parity.json"
            report.write_text(json.dumps({"mode": "something else"}),
                              encoding="utf-8")
            code, _, stderr = self._run(opener, out_dir, "http://127.0.0.1:8100",
                                        ["--parity-report", str(report)],
                                        parity=False)
            self.assertEqual(code, 4)
            self.assertIn("parity", stderr)

    def test_a_parity_report_that_did_not_match_is_refused(self):
        opener = RoutingOpener(rails_url="http://127.0.0.1:8100")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            report = out_dir / "parity.json"
            report.write_text(json.dumps(oracle_parity_report("mismatch")),
                              encoding="utf-8")
            code, _, stderr = self._run(opener, out_dir, "http://127.0.0.1:8100",
                                        ["--parity-report", str(report)],
                                        parity=False)
            self.assertEqual(code, 4)
            self.assertIn("did not match", stderr)


class TierCredentials(unittest.TestCase):
    """Each tier carries its own credential, and the report says so."""

    def _run(self, opener, out_dir, argv_extra):
        arguments = [
            "compare", "--rails-upstream", "http://127.0.0.1:8100",
            "--rust-upstream", "http://127.0.0.1:8099",
            "--out-dir", str(out_dir), "--concurrency", "1", "--warmup", "1",
            "--duration", "0.2", "--repeats", "1", "--timeout", "1",
        ] + list(argv_extra)
        stdout, stderr = io.StringIO(), io.StringIO()
        recorder = CredentialRecordingOpener()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            with mock.patch.object(pb, "Edge", FakeEdge):
                code = pb.main(arguments, opener=recorder)
        return code, stdout.getvalue(), stderr.getvalue(), recorder

    def _files(self, out_dir, rails_value, rust_value):
        out_dir = Path(out_dir)
        rails = out_dir / "rails.token"
        rust = out_dir / "rust.token"
        rails.write_text(rails_value, encoding="utf-8")
        rust.write_text(rust_value, encoding="utf-8")
        return ["--rails-token-file", str(rails),
                "--rust-token-file", str(rust)]

    def test_each_tier_carries_the_credential_named_for_it(self):
        opener = RoutingOpener(rails_url="http://127.0.0.1:8100")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            files = self._files(out_dir, "tok-RAILS-TIER", "tok-RUST-TIER")
            code, _, _, recorder = self._run(opener, out_dir, files)
            self.assertEqual(code, 6)  # no parity verdict in this run
            rails_bearers = {auth for _url, auth, backend in recorder.requests
                             if backend == "canvas" and auth}
            rust_bearers = {auth for _url, auth, backend in recorder.requests
                            if backend == "rust" and auth}
            self.assertEqual(rails_bearers, {"Bearer tok-RAILS-TIER"})
            self.assertEqual(rust_bearers, {"Bearer tok-RUST-TIER"})

    def test_two_named_credentials_with_one_value_are_refused(self):
        opener = RoutingOpener(rails_url="http://127.0.0.1:8100")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            files = self._files(out_dir, "tok-SAME", "tok-SAME")
            code, _, stderr, recorder = self._run(opener, out_dir, files)
            self.assertEqual(code, 4)
            self.assertIn("same bearer token", stderr)
            self.assertEqual(recorder.requests, [])

    def test_a_credential_file_that_cannot_be_read_is_refused(self):
        opener = RoutingOpener(rails_url="http://127.0.0.1:8100")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, stderr, recorder = self._run(
                opener, out_dir, ["--rails-token-file",
                                  str(Path(tmp) / "absent.token")])
            self.assertEqual(code, 4)
            self.assertIn("credential file", stderr)
            self.assertEqual(recorder.requests, [])

    def test_no_credential_at_all_is_refused(self):
        opener = RoutingOpener(rails_url="http://127.0.0.1:8100")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            code, _, stderr, recorder = self._run(opener, out_dir, [])
            self.assertEqual(code, 4)
            self.assertIn("token", stderr)
            self.assertEqual(recorder.requests, [])


class ServerProcessSets(unittest.TestCase):
    """A tier's CPU and memory are the CPU and memory of its processes."""

    def test_the_process_set_of_a_container_is_its_init_and_its_descendants(self):
        # A fake /proc: three processes, one of them the container's
        # init, one its child and one unrelated.
        root = Path(tempfile.mkdtemp(prefix="fake-proc."))
        for pid, ppid in ((100, 1), (101, 100), (102, 101), (200, 1)):
            entry = root / str(pid)
            entry.mkdir()
            stat = ("%d (name) S %d 1 1 1 -1 1 1 1 1 1 1 1 1 1 20 0 1 0 1 1 1"
                    % (pid, ppid))
            (entry / "stat").write_text(stat, encoding="utf-8")
        pids = pb.rails_process_set(None, 100, proc_root=root)
        self.assertEqual(sorted(pids), [100, 101, 102])

    def test_a_tier_without_a_named_process_has_no_process_set(self):
        self.assertEqual(pb.rails_process_set(None, None), [])

    def test_a_pid_is_read_as_one_pid_and_duplicates_are_dropped(self):
        self.assertEqual(pb.as_pid_list("4321"), [4321])
        self.assertEqual(pb.as_pid_list([4321, 4321, 4322]), [4321, 4322])
        self.assertEqual(pb.as_pid_list("not a pid"), [])

    def test_the_tier_numbers_come_from_every_process_of_the_tier(self):
        readings = {10: (1.0, 8 * 2 ** 20), 11: (2.0, 16 * 2 ** 20)}
        sampler = pb.ProcessSetSampler([10, 11],
                                       reader=lambda pid: readings[pid])
        sampler.start()
        readings[10] = (1.5, 8 * 2 ** 20)
        readings[11] = (2.25, 16 * 2 ** 20)
        sample = sampler.stop()
        self.assertTrue(sample["available"])
        self.assertEqual(sample["cpu_s_total"], 0.75)
        self.assertEqual(sample["peak_rss_mb_total"], 24.0)

    def test_a_process_that_cannot_be_read_leaves_the_tier_unavailable(self):
        def reader(pid):
            if pid == 11:
                raise OSError("no such process")
            return (1.0, 4 * 2 ** 20)
        sampler = pb.ProcessSetSampler([10, 11], reader=reader)
        sampler.start()
        sample = sampler.stop()
        self.assertFalse(sample["available"])
        self.assertIsNone(sample["cpu_s_total"])
        self.assertIsNone(sample["peak_rss_mb_total"])
        self.assertIn("reason", sample)


# --------------------------------------------------------------------------- #
# the protected comparison lane
# --------------------------------------------------------------------------- #

REPO_ROOT = Path(__file__).resolve().parents[3]
WORKFLOW = REPO_ROOT / ".github" / "workflows" / "performance-evidence.yml"

RAILS_URL = "https://rails-staging.example:8443"
RAILS_HOST = "rails-staging.example"
RAILS_TOKEN = "tok-RAILS-secret-9f3"
CANDIDATE_TOKEN = "tok-CANDIDATE-fixture-2c7"

# The protected lane reaches the owner's instance through the runner-local
# bridge and over TLS, while the candidate answers on the runner's own
# loopback. Those are not the same path, so the lane measures both tiers
# and publishes no comparison: the difference between the two numbers
# would be the bridge's and the tunnel's, not the applications'. The run
# says so with this exit code.
TUNNELLED_COMPARISON_CODE = 6


def parity_report(backends=("Rust", "Rails"), result="equivalent"):
    """A strict release verdict: two live answers, both equivalent."""
    return {
        "mode": "strict_release",
        "evidence": "live_responses_only",
        "recorded_body_used_as_answer": False,
        "verdicts": [
            {"backend": backend, "case": "courses-get-courses", "status": 200,
             "mismatches": 0 if result == "equivalent" else 2,
             "result": result}
            for backend in backends
        ],
    }


def oracle_parity_report(result="equivalent"):
    """The oracle verdict: two live answers, and each against the recording.

    This is the verdict of the lane that boots the pinned Rails in the
    same job: it compares the candidate's live answer and the live
    pinned instance's answer against the recorded case, and the two live
    answers against each other.
    """
    return {
        "mode": "oracle_equivalence",
        "evidence": "live_responses_only",
        "recorded_body_used_as_answer": False,
        "case": "courses-get-courses",
        "verdicts": [
            {"backend": backend, "case": "courses-get-courses", "status": 200,
             "mismatches": 0 if result == "equivalent" else 2,
             "result": result}
            for backend in ("Rust", "Rails", "Rust-vs-Rails")
        ],
        "result": result,
    }


class FakeBridge:
    """The runner-local bridge, without a process and without a socket."""

    instances = []

    def __init__(self, upstream, token, port, probe_path, timeout=10.0):
        self.upstream = upstream
        self.token = token
        self.port = port
        self.probe_path = probe_path
        self.started = False
        self.stopped = False
        FakeBridge.instances.append(self)

    def start(self):
        self.started = True
        return True, ""

    def pid(self):
        return 4242

    def stop(self):
        self.stopped = True


class UnreachableBridge(FakeBridge):
    """A bridge whose approved endpoint could not be reached over TLS."""

    def start(self):
        self.started = True
        return False, ("the runner-local bridge could not reach the approved "
                       "endpoint (SSLVerificationError)")


class CredentialRecordingOpener:
    """An opener that answers the edge and records every credential it saw.

    The backend the edge is serving at the moment of the request is
    recorded with it, so a test can say which credential reached which
    tier.
    """

    def __init__(self):
        self.requests = []

    def open(self, request, timeout=None):
        edge = FakeEdge.last
        backend = edge.backend if edge is not None else "none"
        self.requests.append((request.full_url,
                              request.headers.get("Authorization"),
                              backend))
        if edge is None or not edge.stamp:
            return FakeResponse(200, {}, OK_BODY.encode())
        return FakeResponse(200, {pb.BACKEND_HEADER: edge.backend},
                            OK_BODY.encode())


class ProtectedLane(unittest.TestCase):
    """The protected lane: its settings, its two credentials, its refusals."""

    def setUp(self):
        FakeBridge.instances = []
        FakeEdge.last = None

    def _environment(self, **overrides):
        environment = {
            pb.RAILS_BASE_URL_ENV: RAILS_URL,
            pb.RAILS_TOKEN_ENV: RAILS_TOKEN,
            pb.RAILS_STAGING_HOST_ENV: RAILS_HOST,
            pb.RUST_CANDIDATE_TOKEN_ENV: CANDIDATE_TOKEN,
        }
        for name, value in overrides.items():
            if value is None:
                environment.pop(name, None)
            else:
                environment[name] = value
        return environment

    def _run(self, out_dir, environment=None, bridge=FakeBridge, opener=None,
             argv=None, parity=parity_report()):
        out_dir = Path(out_dir)
        out_dir.mkdir(parents=True, exist_ok=True)
        report_path = out_dir / "parity.json"
        report_path.write_text(json.dumps(parity), encoding="utf-8")
        arguments = argv or [
            "compare-protected",
            "--rust-upstream", "http://127.0.0.1:8099",
            "--out-dir", str(out_dir),
            "--parity-report", str(report_path),
            "--concurrency", "1", "--warmup", "1", "--duration", "0.2",
            "--repeats", "1", "--timeout", "1",
        ]
        stdout, stderr = io.StringIO(), io.StringIO()
        recorder = opener or CredentialRecordingOpener()
        with mock.patch.dict(os.environ, environment or self._environment()):
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                with mock.patch.object(pb, "Edge", FakeEdge):
                    with mock.patch.object(pb, "BridgeProcess", bridge):
                        code = pb.main(arguments, opener=recorder)
        return code, stdout.getvalue(), stderr.getvalue(), recorder

    def _published(self, out_dir):
        published = ""
        for path in sorted(Path(out_dir).iterdir()):
            if path.is_file():
                published += path.read_text(encoding="utf-8")
        return published

    # -- the settings ----------------------------------------------------- #

    def test_every_missing_setting_is_named_with_the_command_that_sets_it(self):
        for name, kind, _purpose in pb.PROTECTED_SETTINGS:
            with self.subTest(setting=name):
                with tempfile.TemporaryDirectory() as tmp:
                    code, _, stderr, _ = self._run(
                        tmp, environment=self._environment(**{name: None}))
                    self.assertEqual(code, 4)
                    self.assertIn(name, stderr)
                    self.assertIn("%s set %s --env %s"
                                  % ("gh variable" if kind == "variable"
                                     else "gh secret", name,
                                     pb.PROTECTED_ENVIRONMENT), stderr)
                    self.assertIn("performance-staging", stderr)

    def test_the_missing_setting_message_never_prints_a_value(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, stdout, stderr, _ = self._run(
                tmp, environment=self._environment(**{pb.RAILS_TOKEN_ENV: None}))
            self.assertEqual(code, 4)
            self.assertNotIn(RAILS_URL, stderr)
            self.assertNotIn(RAILS_TOKEN, stderr)
            self.assertNotIn(CANDIDATE_TOKEN, stderr)
            self.assertNotIn(RAILS_HOST, stderr)

    def test_a_complete_environment_is_not_refused(self):
        refusal = pb.protected_settings_refusal(self._environment())
        self.assertIsNone(refusal)

    def test_the_preflight_checks_the_settings_without_starting_anything(self):
        with tempfile.TemporaryDirectory() as tmp:
            stdout, stderr = io.StringIO(), io.StringIO()
            with mock.patch.dict(os.environ, self._environment()):
                with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                    code = pb.main(["compare-protected", "--preflight",
                                    "--out-dir", str(Path(tmp) / "perf")])
            self.assertEqual(code, 0)
            self.assertIn("preflight", stdout.getvalue())
            self.assertEqual(FakeBridge.instances, [])

    # -- the endpoint ----------------------------------------------------- #

    def test_a_plain_http_endpoint_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr, _ = self._run(
                tmp, environment=self._environment(
                    **{pb.RAILS_BASE_URL_ENV: "http://" + RAILS_HOST}))
            self.assertEqual(code, 4)
            self.assertIn("HTTPS", stderr)

    def test_an_endpoint_that_is_not_the_approved_host_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr, _ = self._run(
                tmp, environment=self._environment(
                    **{pb.RAILS_BASE_URL_ENV: "https://other-staging.example"}))
            self.assertEqual(code, 4)
            self.assertIn("approved", stderr)

    def test_an_endpoint_with_a_query_or_credentials_is_refused(self):
        for url in ("https://%s/?token=1" % RAILS_HOST,
                    "https://user:pass@%s" % RAILS_HOST):
            with self.subTest(url=url):
                with tempfile.TemporaryDirectory() as tmp:
                    code, _, stderr, _ = self._run(
                        tmp, environment=self._environment(
                            **{pb.RAILS_BASE_URL_ENV: url}))
                    self.assertEqual(code, 4)
                    self.assertIn("compare refused", stderr)

    # -- the two credentials ----------------------------------------------- #

    def test_one_credential_for_both_tiers_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr, _ = self._run(
                tmp, environment=self._environment(
                    **{pb.RUST_CANDIDATE_TOKEN_ENV: RAILS_TOKEN}))
            self.assertEqual(code, 4)
            self.assertIn(pb.RAILS_TOKEN_ENV, stderr)
            self.assertIn(pb.RUST_CANDIDATE_TOKEN_ENV, stderr)
            self.assertNotIn(RAILS_TOKEN, stderr)

    def test_each_tier_carries_its_own_credential(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, _, _, recorder = self._run(tmp)
            # The run measured both tiers; it published no comparison,
            # because the two tiers' paths are not the same shape.
            self.assertEqual(code, TUNNELLED_COMPARISON_CODE)
            # The edge is asked which backend it routes with before a
            # tier is timed, and that probe carries no credential; only
            # the measured requests do.
            rails_bearers = {auth for _url, auth, backend in recorder.requests
                              if backend == "canvas" and auth}
            rust_bearers = {auth for _url, auth, backend in recorder.requests
                            if backend == "rust" and auth}
            self.assertEqual(rails_bearers, {"Bearer " + RAILS_TOKEN})
            self.assertEqual(rust_bearers, {"Bearer " + CANDIDATE_TOKEN})

    def test_the_rails_credential_never_reaches_the_rust_tier(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, stdout, stderr, recorder = self._run(tmp)
            self.assertEqual(code, TUNNELLED_COMPARISON_CODE)
            for url, auth, backend in recorder.requests:
                if backend == "rust":
                    self.assertNotIn(RAILS_TOKEN, auth or "")
                if backend == "canvas":
                    self.assertNotIn(CANDIDATE_TOKEN, auth or "")
            published = stdout + stderr + self._published(tmp)
            self.assertNotIn(RAILS_TOKEN, published)
            self.assertNotIn(CANDIDATE_TOKEN, published)

    def test_the_published_payload_names_both_credentials_and_neither_value(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, _, _, _ = self._run(tmp)
            self.assertEqual(code, TUNNELLED_COMPARISON_CODE)
            payload = json.loads((Path(tmp) / "compare.json").read_text(
                encoding="utf-8"))
            credentials = payload["credentials"]
            self.assertTrue(credentials["separate"])
            self.assertTrue(credentials["distinct"])
            self.assertEqual(credentials["rails_tier"]["setting"],
                             pb.RAILS_TOKEN_ENV)
            self.assertEqual(credentials["rust_tier"]["setting"],
                             pb.RUST_CANDIDATE_TOKEN_ENV)
            self.assertFalse(credentials["rails_tier"]["published"])
            self.assertFalse(credentials["rust_tier"]["published"])

    def test_the_approved_endpoint_never_reaches_the_published_payload(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, stdout, stderr, _ = self._run(tmp)
            self.assertEqual(code, TUNNELLED_COMPARISON_CODE)
            published = stdout + stderr + self._published(tmp)
            self.assertNotIn(RAILS_URL, published)
            self.assertNotIn(RAILS_HOST, published)
            self.assertIn(pb.REDACTED, published)

    # -- live parity first ------------------------------------------------ #

    def test_the_lane_measures_nothing_without_a_parity_report(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr, recorder = self._run(tmp, argv=[
                "compare-protected", "--rust-upstream", "http://127.0.0.1:8099",
                "--out-dir", str(Path(tmp)), "--concurrency", "1",
                "--warmup", "1", "--duration", "0.2", "--repeats", "1",
            ])
            self.assertEqual(code, 4)
            self.assertIn("parity", stderr)
            self.assertEqual(recorder.requests, [])

    def test_a_parity_mismatch_stops_the_measurement(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr, recorder = self._run(
                tmp, parity=parity_report(result="mismatch"))
            self.assertEqual(code, 4)
            self.assertIn("did not match", stderr)
            self.assertEqual(recorder.requests, [])

    def test_a_parity_report_that_is_not_live_is_refused(self):
        report = parity_report()
        report["evidence"] = "recording"
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr, _ = self._run(tmp, parity=report)
            self.assertEqual(code, 4)
            self.assertIn("live", stderr)

    def test_a_parity_report_that_used_the_recording_as_an_answer_is_refused(self):
        report = parity_report()
        report["recorded_body_used_as_answer"] = True
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr, _ = self._run(tmp, parity=report)
            self.assertEqual(code, 4)
            self.assertIn("recording", stderr)

    def test_the_published_payload_carries_the_live_parity_verdict(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, _, _, _ = self._run(tmp)
            self.assertEqual(code, TUNNELLED_COMPARISON_CODE)
            payload = json.loads((Path(tmp) / "compare.json").read_text(
                encoding="utf-8"))
            self.assertEqual(payload["parity"]["evidence"], "live_responses_only")
            self.assertEqual(payload["parity"]["result"], "equivalent")

    # -- fail closed ------------------------------------------------------- #

    def test_an_unavailable_tier_fails_the_run_and_publishes_no_comparison(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr, _ = self._run(tmp, bridge=UnreachableBridge)
            self.assertNotEqual(code, 0)
            self.assertEqual(code, 5)
            payload = json.loads((Path(tmp) / "compare.json").read_text(
                encoding="utf-8"))
            self.assertEqual(payload["verdict"], "incomplete")
            self.assertFalse(payload["comparison_published"])
            self.assertEqual(payload["tiers"]["canvas"]["status"], "unavailable")
            self.assertIn("approved endpoint", payload["rails_upstream_reason"])
            self.assertEqual(payload["delta"]["status"], "unavailable")
            self.assertEqual(payload["delta"]["metrics"], {})

    def test_a_tier_the_edge_does_not_serve_fails_the_run(self):
        class NeverSwitches(FakeEdge):
            def reload(self):
                self.reloads += 1
                self.backend = "canvas"

        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            out_dir.mkdir(parents=True, exist_ok=True)
            (out_dir / "parity.json").write_text(
                json.dumps(parity_report()), encoding="utf-8")
            stdout, stderr = io.StringIO(), io.StringIO()
            with mock.patch.dict(os.environ, self._environment()):
                with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                    with mock.patch.object(pb, "Edge", NeverSwitches):
                        with mock.patch.object(pb, "BridgeProcess", FakeBridge):
                            code = pb.main([
                                "compare-protected",
                                "--rust-upstream", "http://127.0.0.1:8099",
                                "--out-dir", str(out_dir),
                                "--parity-report", str(out_dir / "parity.json"),
                                "--concurrency", "1", "--warmup", "1",
                                "--duration", "0.2", "--repeats", "1",
                                "--timeout", "1",
                            ], opener=CredentialRecordingOpener())
            self.assertEqual(code, 5)
            payload = json.loads((out_dir / "compare.json").read_text(
                encoding="utf-8"))
            self.assertEqual(payload["verdict"], "incomplete")
            self.assertFalse(payload["comparison_published"])

    def test_the_bridge_is_stopped_when_the_run_is_over(self):
        with tempfile.TemporaryDirectory() as tmp:
            self._run(tmp)
            self.assertTrue(FakeBridge.instances)
            self.assertTrue(FakeBridge.instances[-1].stopped)

    def test_the_edge_reaches_the_approved_instance_through_the_bridge(self):
        # The shipped edge names the bridge's loopback address as its
        # Rails upstream, and the approved endpoint appears nowhere in
        # the configuration the edge runs.
        with tempfile.TemporaryDirectory() as tmp:
            created = []
            original = tempfile.mkdtemp

            def spy(*args, **kwargs):
                path = original(*args, **kwargs)
                created.append(Path(path))
                return path

            out_dir = Path(tmp)
            out_dir.mkdir(parents=True, exist_ok=True)
            (out_dir / "parity.json").write_text(
                json.dumps(parity_report()), encoding="utf-8")
            with mock.patch.object(pb.tempfile, "mkdtemp", spy):
                with mock.patch.dict(os.environ, self._environment()):
                    with mock.patch.object(pb, "Edge", FakeEdge):
                        with mock.patch.object(pb, "BridgeProcess", FakeBridge):
                            with contextlib.redirect_stdout(io.StringIO()):
                                with contextlib.redirect_stderr(io.StringIO()):
                                    code = pb.main([
                                        "compare-protected",
                                        "--rust-upstream", "http://127.0.0.1:8099",
                                        "--out-dir", str(out_dir),
                                        "--parity-report", str(out_dir / "parity.json"),
                                        "--concurrency", "1", "--warmup", "1",
                                        "--duration", "0.2", "--repeats", "1",
                                        "--timeout", "1",
                                    ], opener=CredentialRecordingOpener())
            self.assertEqual(code, TUNNELLED_COMPARISON_CODE)
            bridge = FakeBridge.instances[-1]
            rendered = (created[-1] / "nginx.conf").read_text(encoding="utf-8")
            self.assertIn("server 127.0.0.1:%d;" % bridge.port, rendered)
            self.assertNotIn(RAILS_HOST, rendered)
            self.assertNotIn(RAILS_URL, rendered)


class TlsBridgeForwarding(unittest.TestCase):
    """The runner-local bridge: what it forwards, and what it refuses."""

    def setUp(self):
        FakeBridge.instances = []

    def _handler(self, authorization=None, path="/api/v1/courses"):
        headers = {"Host": "127.0.0.1:8081"}
        if authorization is not None:
            headers["Authorization"] = authorization
        return FakeHandler(path=path, headers=headers)

    def test_the_bridge_forwards_the_rails_tier_to_the_approved_endpoint(self):
        forwarder = FakeForwarder()
        bridge = pb.TlsBridge(RAILS_URL, RAILS_TOKEN, 0, forwarder=forwarder)
        handler = self._handler("Bearer " + RAILS_TOKEN)
        bridge.handle(handler)
        self.assertEqual(handler.status, 200)
        self.assertEqual(len(forwarder.calls), 1)
        call = forwarder.calls[0]
        self.assertEqual(call["path"], "/api/v1/courses")
        self.assertEqual(call["headers"]["Authorization"],
                         "Bearer " + RAILS_TOKEN)

    def test_the_bridge_refuses_a_request_that_is_not_the_rails_credential(self):
        forwarder = FakeForwarder()
        bridge = pb.TlsBridge(RAILS_URL, RAILS_TOKEN, 0, forwarder=forwarder)
        handler = self._handler("Bearer " + CANDIDATE_TOKEN)
        bridge.handle(handler)
        self.assertEqual(handler.status, 403)
        self.assertEqual(forwarder.calls, [])
        self.assertIn((pb.BRIDGE_ERROR_HEADER, "credential-mismatch"),
                      handler.sent)

    def test_the_bridge_refuses_a_request_without_a_credential(self):
        forwarder = FakeForwarder()
        bridge = pb.TlsBridge(RAILS_URL, RAILS_TOKEN, 0, forwarder=forwarder)
        handler = self._handler()
        bridge.handle(handler)
        self.assertEqual(handler.status, 403)
        self.assertEqual(forwarder.calls, [])

    def test_the_bridge_answers_its_own_health_path(self):
        forwarder = FakeForwarder()
        bridge = pb.TlsBridge(RAILS_URL, RAILS_TOKEN, 0, forwarder=forwarder)
        handler = self._handler(path=pb.BRIDGE_HEALTH_PATH)
        bridge.handle(handler)
        self.assertEqual(handler.status, 200)
        self.assertEqual(forwarder.calls, [])

    def test_an_unreachable_approved_endpoint_is_reported_categorically(self):
        forwarder = FakeForwarder(error=ConnectionRefusedError("no route"))
        bridge = pb.TlsBridge(RAILS_URL, RAILS_TOKEN, 0, forwarder=forwarder)
        handler = self._handler("Bearer " + RAILS_TOKEN)
        bridge.handle(handler)
        self.assertEqual(handler.status, 502)
        self.assertIn((pb.BRIDGE_ERROR_HEADER, "upstream-ConnectionRefusedError"),
                      handler.sent)


class HttpsUpstream(unittest.TestCase):
    """The TLS hop: the session to the approved endpoint."""

    def test_the_session_names_the_approved_host_and_drops_hop_headers(self):
        connection = FakeConnection()
        forwarder = pb.HttpsForwarder(RAILS_URL, timeout=1.0)
        forwarder._local.connection = connection
        status, headers, body = forwarder.forward(
            "GET", "/api/v1/courses",
            {"Authorization": "Bearer " + RAILS_TOKEN,
             "Host": "127.0.0.1:8081",
             "Connection": "keep-alive",
             "Content-Length": "0"},
            b"")
        self.assertEqual(status, 200)
        method, path, sent_body, sent_headers = connection.requests[0]
        self.assertEqual(method, "GET")
        self.assertEqual(path, "/api/v1/courses")
        self.assertEqual(sent_headers["Host"], "rails-staging.example:8443")
        self.assertEqual(sent_headers["Authorization"], "Bearer " + RAILS_TOKEN)
        self.assertNotIn("Connection", sent_headers)
        self.assertNotIn("Content-Length", sent_headers)
        self.assertNotIn("content-length", [name.lower() for name, _v in headers])

    def test_the_session_verifies_the_certificate_by_default(self):
        forwarder = pb.HttpsForwarder(RAILS_URL, timeout=1.0)
        self.assertTrue(forwarder.context.check_hostname)
        self.assertEqual(forwarder.context.verify_mode, ssl.CERT_REQUIRED)


class EdgeBackendStamp(unittest.TestCase):
    """The edge's stamp is read from an error answer as well."""

    def test_an_error_answer_that_carries_the_stamp_counts_as_switched(self):
        class ErrorOpener:
            def open(self, request, timeout=None):
                raise urllib.error.HTTPError(
                    request.full_url, 401, "Unauthorized",
                    FakeHeaders({pb.BACKEND_HEADER: "rust"}), None)

        self.assertTrue(pb.wait_for_backend("http://127.0.0.1:1", "rust", 2.0,
                                            opener=ErrorOpener()))

    def test_an_error_answer_without_the_stamp_does_not(self):
        class ErrorOpener:
            def open(self, request, timeout=None):
                raise urllib.error.HTTPError(
                    request.full_url, 401, "Unauthorized", FakeHeaders({}), None)

        self.assertFalse(pb.wait_for_backend("http://127.0.0.1:1", "rust", 0.5,
                                             opener=ErrorOpener()))

    def test_a_plain_answer_with_the_stamp_counts_as_switched(self):
        class OkOpener:
            def open(self, request, timeout=None):
                return FakeResponse(200, {pb.BACKEND_HEADER: "canvas"},
                                    OK_BODY.encode())

        self.assertTrue(pb.wait_for_backend("http://127.0.0.1:1", "canvas", 2.0,
                                            opener=OkOpener()))


class WorkflowWiring(unittest.TestCase):
    """The compare job is protected, manual and fail-closed."""

    def setUp(self):
        self.text = WORKFLOW.read_text(encoding="utf-8")

    def _job_block(self, job):
        """The named job's own lines, from its header to the next job."""
        lines = self.text.splitlines()
        start = None
        for index, line in enumerate(lines):
            if line == f"  {job}:":
                start = index
                break
        self.assertIsNotNone(start, f"the {job} job is not in the workflow")
        for index in range(start + 1, len(lines)):
            if re.match(r"^  [A-Za-z0-9_-]+:\s*$", lines[index]):
                return "\n".join(lines[start:index])
        return "\n".join(lines[start:])

    def _compare_block(self):
        return self._job_block("compare")

    def _step(self, block, title):
        """One step's own lines, from its name to the next step."""
        lines = block.splitlines()
        start = None
        for index, line in enumerate(lines):
            if line.strip().startswith("- name: " + title):
                start = index
                break
        self.assertIsNotNone(start, "the step %r is not in the job" % title)
        for index in range(start + 1, len(lines)):
            if lines[index].strip().startswith("- name:") or \
                    lines[index].strip().startswith("- uses:"):
                return "\n".join(lines[start:index])
        return "\n".join(lines[start:])

    def _run_script(self, step):
        """The shell a step runs, without its env block."""
        lines = step.splitlines()
        for index, line in enumerate(lines):
            if line.strip() == "run: |":
                script = []
                for follow in lines[index + 1:]:
                    if follow.strip() and not follow.startswith(" " * 10):
                        break
                    script.append(follow.strip())
                return "\n".join(script)
        return ""

    def test_the_compare_job_runs_in_the_protected_environment(self):
        self.assertIn("environment: performance-staging", self._compare_block())

    def test_the_compare_job_is_a_manual_one(self):
        block = self._compare_block()
        self.assertIn("github.event_name == 'workflow_dispatch'", block)

    def test_the_compare_job_carries_no_protected_setting(self):
        # The compare job builds both of its tiers, so it reads none of
        # the protected environment's settings: the owner's endpoint, the
        # owner's credential and the owner's approved host are not in it.
        block = self._compare_block()
        for name in ("RAILS_BASE_URL", "RAILS_TOKEN", "RAILS_STAGING_HOST",
                     "RUST_CANDIDATE_TOKEN"):
            self.assertNotIn(name, block)

    def test_the_compare_job_s_own_env_holds_only_constants(self):
        # The job-level env carries the pinned commit and the test-only
        # container values. Every one of them is a constant: an
        # expression there would put the protected environment's values
        # in front of every step of the job.
        try:
            import yaml
        except ImportError:
            self.skipTest("PyYAML is not installed")
        document = yaml.safe_load(self.text)
        environment = document["jobs"]["compare"].get("env") or {}
        self.assertTrue(environment)
        for name, value in environment.items():
            with self.subTest(setting=name):
                self.assertNotIn("${{", str(value))
                self.assertNotIn("secrets.", str(value))
                self.assertNotIn("vars.", str(value))

    def test_no_credential_is_passed_on_the_command_line(self):
        block = self._compare_block()
        # The Rails credential is the owner's: it never reaches a command
        # line, a process table or a log line.
        self.assertNotIn("$RAILS_TOKEN", block)
        # The measurement carries no credential value on its command
        # line: each tier's credential is read from a file.
        script = self._run_script(self._step(block, "Compare the Rails tier"))
        self.assertNotIn("--token ", script)
        self.assertNotIn("RAILS_BASE_URL", script)
        self.assertNotIn("RAILS_TOKEN", script)
        self.assertNotIn("RUST_CANDIDATE_TOKEN", script)
        self.assertIn("--rails-token-file", script)
        self.assertIn("--rust-token-file", script)

    def test_the_comparison_boots_both_tiers_in_the_job(self):
        # The Rails tier boots pinned Canvas in this job; the Rust tier
        # runs the verified release executable from the same workflow run.
        block = self._compare_block()
        self.assertIn("canvas-oracle", block)
        self.assertIn("instructure/canvas-lms", block)
        self.assertIn("seed_replay_db.py --profile root-account-sis", block)
        self.assertIn("./target/release/star-http &", block)

    def test_all_consumers_require_the_same_verified_release_executable(self):
        producer = self._job_block("candidate")
        self.assertIn("cargo build --locked --release --bin star-http", producer)
        self.assertIn("sha256sum star-http > candidate.sha256", producer)
        self.assertIn('"$GITHUB_SHA" > candidate.commit', producer)
        self.assertIn("uses: actions/upload-artifact@v4", producer)
        restore = self._step(producer, "Reuse an already verified main release")
        self.assertIn("github.ref == 'refs/heads/main'", restore)
        self.assertIn("python3 tools/ci/restore_release.py", restore)
        normal_build = self._step(producer, "Build the locked release on cache miss")
        self.assertIn("steps.release.outputs.restored != 'true'", normal_build)
        self.assertNotIn("environment:", producer)
        self.assertNotIn("secrets.", producer)
        artifact = "name: performance-candidate-${{ github.sha }}"
        self.assertIn(artifact, producer)
        for job in ("evidence", "compare", "strict-release"):
            with self.subTest(job=job):
                block = self._job_block(job)
                self.assertIn("needs: candidate", block)
                self.assertIn(artifact, block)
                self.assertIn("uses: actions/download-artifact@v4", block)
                self.assertNotIn("run-id:", block)
                self.assertNotIn("cargo build", block)
                gate = self._step(block, "Require the candidate build")
                self.assertIn("needs.candidate.result", gate)
                self.assertIn('test "$BUILD_RESULT" = success', gate)
                verification = self._run_script(
                    self._step(block, "Verify benchmark commit and checksum"))
                self.assertIn('test "$(cat candidate.commit)" = "$GITHUB_SHA"', verification)
                self.assertIn("sha256sum -c candidate.sha256", verification)
                self.assertLess(block.index(artifact), block.index("sha256sum -c"))
                self.assertLess(block.index("sha256sum -c"),
                                block.index("./target/release/star-http &"))

    def test_both_backends_are_reached_over_the_runner_s_loopback(self):
        # The Rails tier's container port is published on the runner's
        # loopback and on nothing else, and the candidate answers on the
        # runner's loopback. Two loopback paths are the same shape; a
        # tunnel and a loopback are not.
        block = self._compare_block()
        self.assertIn('-p "127.0.0.1:${ORACLE_HOST_PORT}:${ORACLE_PORT}"', block)
        script = self._run_script(self._step(block, "Compare the Rails tier"))
        self.assertIn('--rails-upstream "http://127.0.0.1:${ORACLE_HOST_PORT}"',
                      script)
        self.assertIn('--rust-upstream "http://127.0.0.1:${STAR_PORT}"', script)

    def test_the_two_tiers_are_not_given_the_same_address(self):
        # The shipped edge configuration names 127.0.0.1:8080 as the
        # candidate's own upstream, so the Rails tier is published on
        # another loopback port: two tiers with one address are one
        # backend.
        block = self._compare_block()
        self.assertIn('ORACLE_HOST_PORT: "18080"', block)
        self.assertIn('ORACLE_PORT: "8080"', block)

    def test_the_measurement_names_the_processes_of_both_tiers(self):
        # The CPU and the memory of a tier that runs in a container are
        # the CPU and the memory of that container's whole process set.
        script = self._run_script(self._step(self._compare_block(),
                                              "Compare the Rails tier"))
        self.assertIn("--rails-container-pid", script)
        self.assertIn("--rust-pid", script)

    def test_the_live_parity_check_runs_before_the_measurement(self):
        block = self._compare_block()
        parity = block.index("Require live parity before anything is measured")
        measurement = block.index("Compare the Rails tier and the Rust tier")
        self.assertLess(parity, measurement)

    def test_the_compare_step_fails_the_job_on_any_non_zero_exit(self):
        block = self._compare_block()
        self.assertIn('-ne 0', block)
        self.assertIn('exit "$status"', block)

    def test_the_every_referenced_path_exists(self):
        for path in ("migration/tools/parity/perf_bench.py",
                     "migration/tools/parity/equivalence_check.py",
                     "migration/tools/parity/seed_replay_db.py",
                     "migration/rust/app-cases/http",
                     "infra/star-edge/nginx.conf",
                     "infra/star-edge/enabled.map"):
            with self.subTest(path=path):
                self.assertTrue((REPO_ROOT / path).exists(), path)

    def test_the_workflow_parses(self):
        try:
            import yaml
        except ImportError:
            self.skipTest("PyYAML is not installed")
        document = yaml.safe_load(self.text)
        self.assertIn("compare", document["jobs"])
        job = document["jobs"]["compare"]
        self.assertEqual(job["environment"], "performance-staging")
        self.assertIn("workflow_dispatch", job["if"])
        for step in job["steps"]:
            with self.subTest(step=step.get("name")):
                for name, value in (step.get("env") or {}).items():
                    if name in ("RAILS_BASE_URL", "RAILS_TOKEN",
                                "RAILS_STAGING_HOST", "RUST_CANDIDATE_TOKEN"):
                        self.assertIn("${{", str(value))


class FakeWriter:
    """The socket a handler writes to, without a socket."""

    def __init__(self):
        self.chunks = []

    def write(self, data):
        self.chunks.append(data)


class FakeHandler:
    """The server side of one bridge request, without a socket."""

    def __init__(self, path="/api/v1/courses", headers=None, command="GET",
                 body=b""):
        self.path = path
        self.headers = headers or {}
        self.command = command
        self.rfile = io.BytesIO(body)
        self.status = None
        self.sent = []
        self.wfile = FakeWriter()

    def send_response(self, status):
        self.status = status

    def send_header(self, name, value):
        self.sent.append((name, value))

    def end_headers(self):
        pass


class FakeForwarder:
    """A forwarder that records what the bridge handed it."""

    def __init__(self, status=200, body=b"[]", headers=None, error=None):
        self.calls = []
        self.status = status
        self.body = body
        self.headers = headers or [("Content-Type", "application/json")]
        self.error = error

    def forward(self, method, path, headers, body):
        self.calls.append({"method": method, "path": path,
                           "headers": dict(headers or {}), "body": body})
        if self.error is not None:
            raise self.error
        return self.status, self.headers, self.body


class FakeHttpResponse:
    """What a connection answers with."""

    def __init__(self, status, headers, body):
        self.status = status
        self._headers = headers
        self._body = body

    def read(self):
        return self._body

    def getheaders(self):
        return list(self._headers)


class FakeConnection:
    """A TLS session, without a socket."""

    def __init__(self):
        self.requests = []
        self.closed = False

    def request(self, method, path, body=None, headers=None):
        self.requests.append((method, path, body, headers))

    def getresponse(self):
        return FakeHttpResponse(200, [("Content-Type", "application/json"),
                                      ("Content-Length", "2")], b"[]")

    def close(self):
        self.closed = True


if __name__ == "__main__":
    unittest.main()
