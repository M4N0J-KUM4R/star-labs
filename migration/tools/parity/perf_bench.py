#!/usr/bin/env python3
"""Benchmark harness for the Canvas -> Rust migration's read-only listings.

Measures the port (`star-http`) serving the recorded listing cases, under
the rules the performance-evidence brief sets:

* **Correct responses only.** A response counts when it is a 200 whose
  body is the recorded answer's shape (a JSON array of course objects,
  i.e. the corpus's own `courses-get-courses` answer) — and, when the port
  answers behind the pilot edge, only when the `x-star-edge-backend` header
  says the intended backend answered. Latency percentiles, throughput,
  CPU-seconds per 1,000 correct responses and peak memory describe only
  correct responses; everything else is bucketed and reported.
* **Same budget everywhere.** One snapshot (the seeded replay database —
  the same state the corpus was recorded against), one actor (the replay
  token), one warm-up, one request mix, one concurrency, one duration, for
  every configuration measured. Configurations differ only in what they
  point at.
* **A comparison needs the two tiers measured the same way.** Two usable
  tiers are not enough on their own. The two of them have to have been
  measured over network paths of the same shape — the same hops, the same
  distance from the edge, the same transport — and against data proven to
  be the same data by a live parity verdict. The driver describes each
  tier's path, publishes the description, and refuses to publish a
  comparison when the two descriptions differ: one tier measured over a
  public tunnel and the other over loopback measures the tunnel, and the
  gap between the two numbers is the tunnel's.
* **Repeats and raw data.** Every repeat writes per-request JSONL (send
  time, latency, status, backend header, correct, error kind); the summary
  aggregates over repeats. The commands that ran are recorded in the
  summary, so a number can always be traced to the command that made it.

The database snapshot and the actor are the replay fixtures: the corpus
was recorded against a seeded Canvas, so the ids resolve in the replay
database, and the token is the one `token_tool.py` mints for that seed.

What this tool cannot do from a sandbox: compare against a real Rails
instance, or run against production. It measures the port and the mock
upstream; the Rails side of the comparison needs a reachable Canvas
staging URL, which the CI job records as unverified when absent.

Subcommands:
    bench   run one configuration against a live URL and write raw + summary
    compare
            measure the Rails tier and the Rust tier of the same listing
            through the SAME front edge: one nginx process, one listening
            port, two allowlist tiers, the identical request mix at the
            identical budget against the identical edge URL. The driver
            renders and starts the shipped edge itself
            (`infra/star-edge/nginx.conf`) with its own addresses, under
            the same drift rule `star_edge_check.py` applies, so the two
            tiers differ only in the allowlist the edge serves. Every
            answer of a tier has to be attributed through
            `x-star-edge-backend`: a tier that cannot be attributed is
            unavailable or failed, never a pass. The Rails endpoint is
            redacted and the bearer token is never published. This is the
            local lane: its endpoint and credential are command-line
            arguments, so it is for an instance the run owns.
    compare-protected
            the same two tiers, against the owner's own Rails instance.
            Every setting it needs -- the approved endpoint, the Rails
            credential, the one host the owner approves, the candidate's
            own credential -- is the protected environment's and is read
            from the environment, so none of it sits in the process
            table or in a recorded command. The two tiers carry SEPARATE
            credentials: the Rails tier carries `RAILS_TOKEN` and the
            Rust tier carries `RUST_CANDIDATE_TOKEN`, and the lane
            refuses to run when the two are the same value. The approved
            instance is HTTPS and the shipped edge proxies plain HTTP
            upstreams, so the edge reaches it through the runner-local
            bridge this lane starts (a loopback listener that opens a
            verified TLS session to the approved endpoint). Live parity
            is checked before anything is measured: without a passing
            parity report the lane measures nothing. A tier that could
            not be measured fails the run -- it is never a quiet
            `incomplete` that leaves the job green.
    staging-safe
            run the same measurement against a protected staging endpoint
            without disclosing it. The target and the credential come from
            the environment, the target has to name the one hostname the
            owner approved (`STAR_PERF_APPROVED_HOST`), a redirect is
            never followed, no database is contacted, and neither the
            host/URL, the request text nor the bearer token reaches a log
            line, an exception, the JSONL, the recorded commands or any
            artifact. It fails when a measured request was not correct or
            was served by the wrong backend.
    tls-bridge
            the runner-local bridge the protected lane starts: a loopback
            HTTP listener that forwards to the approved HTTPS endpoint
            over a verified TLS session and refuses any request that does
            not carry the Rails credential. It is its own process, so its
            CPU and memory are sampled as a named part of the measured
            stack. The endpoint and the credential come from the
            environment.
    pg-load sample PostgreSQL's `pg_stat_database` deltas while a
            configuration runs (used by bench; kept a subcommand so its
            degradation is visible and testable)
    self-test
            prove the measurement core against a stub upstream: correct
            counting, percentile math, backend attribution, error
            bucketing. No real port needed.

Usage:
    perf_bench.py bench --url http://127.0.0.1:8099 \\
        --token "$STAR_REPLAY_TOKEN" --label rust_direct \\
        --out-dir perf --concurrency 6 --warmup 40 --duration 8 --repeats 2

    # the staging-safe lane: the endpoint and the credential are the
    # protected environment's, never this command line
    STAR_PERF_TARGET_URL=... STAR_PERF_TOKEN=... \\
    STAR_PERF_APPROVED_HOST=... \\
        perf_bench.py staging-safe --expected-backend rust \\
        --label staging_rust --out-dir perf

    # the two tiers of the same listing through one front edge: the
    # driver renders and starts the shipped edge with its own addresses
    perf_bench.py compare --rails-upstream http://127.0.0.1:8100 \
        --rust-upstream http://127.0.0.1:8099 \
        --token "$STAR_REPLAY_TOKEN" --out-dir perf \
        --concurrency 6 --warmup 40 --duration 8 --repeats 2 \
        --nginx /usr/sbin/nginx

Exit codes: 0 the measurement is usable; 3 the measurement is refused
(a measured request was not correct, or was served by the wrong backend,
or a compare tier failed its checks); 4 the run refused its inputs (a
missing or unacceptable target, a stale configuration, an upstream the
shipped edge cannot proxy, a missing protected setting, or no passing
parity report); 5 the measurement is unavailable (a compare tier could
not be run, so nothing was compared); 6 the two tiers were measured but
the comparison was not published, because their network paths were not
of the same shape or no live parity verdict proved their data to be the
same data. A run that publishes no comparison never exits 0.

Stdlib only. No timestamps inside the numbers (only in the run log), no
absolute paths in the written summary.
"""

from __future__ import annotations

import argparse
import http.client
import http.server
import ipaddress
import json
import math
import os
import re
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import urlsplit

BACKEND_HEADER = "x-star-edge-backend"

# The listing the benchmark drives, and the shape a correct answer has.
LISTING_PATH = "/api/v1/courses"

# --------------------------------------------------------------------------- #
# staging-safe mode
# --------------------------------------------------------------------------- #
# The staging-safe lane measures a protected staging endpoint and must not
# disclose it. Three values can carry a secret out of a benchmark: the
# endpoint (host/URL), the credential, and the database URL. In this mode
# none of them reaches a log line, an exception, the raw JSONL, the
# summary's recorded commands or any artifact:
#
# * the endpoint and the credential are read from the environment, so they
#   never sit in the process table or in the recorded command;
# * the summary records a placeholder instead of the URL, and the JSONL
#   records a safe label instead of the served backend's raw value;
# * every published string is finally scrubbed of the protected values and
#   of anything URL-shaped.
#
# The same policy as `equivalence_check.py`'s strict gate: a redirect is
# refused rather than followed, and a known production host is refused
# outright. The rules are repeated here rather than imported so this tool
# stays standalone.

STAR_PERF_TARGET_URL_ENV = "STAR_PERF_TARGET_URL"
STAR_PERF_TOKEN_ENV = "STAR_PERF_TOKEN"
STAR_PERF_APPROVED_HOST_ENV = "STAR_PERF_APPROVED_HOST"

REDACTED = "[redacted]"

# A value that may be published: the run label. Anything else (a URL, a
# space, a slash) is refused, so a response cannot smuggle text into an
# artifact.
SAFE_LABEL = re.compile(r"^[A-Za-z0-9._:-]{1,64}$")

# The only backend labels that may be published. A response's
# `x-star-edge-backend` value is either one of these or it is
# `unrecognized`: a header is a response-controlled value, and even one
# that looks like a harmless label is not evidence.
ALLOWED_BACKEND_LABELS = ("rust", "canvas")
UNRECOGNIZED_BACKEND = "unrecognized"

# The hosts Canvas' production runs on. Staging-safe evidence must never
# come from production.
PRODUCTION_HOSTS = ("instructure.com", "canvaslms.com")

# A local port the harness owns may be measured over plain HTTP; anything
# else carries a bearer token and has to be HTTPS.
LOOPBACK_HOSTS = ("127.0.0.1", "localhost", "::1")


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def percentile(sorted_values: list[float], fraction: float) -> float:
    """A percentile by the nearest-rank method on already-sorted values.

    The same definition for every number this tool reports: rank
    ceil(fraction * n), 1-based, so p50 of [1..4] is the 2nd value and
    p95 of 100 values is the 95th.
    """
    if not sorted_values:
        return float("nan")
    rank = max(1, math.ceil(fraction * len(sorted_values)))
    return sorted_values[rank - 1]


def percentiles(latencies_ms: list[float]) -> dict:
    ordered = sorted(latencies_ms)
    out = {"n": len(ordered)}
    for name, fraction in (("p50", 0.50), ("p95", 0.95), ("p99", 0.99)):
        out[name] = round(percentile(ordered, fraction), 3)
    out["max"] = round(ordered[-1], 3) if ordered else None
    return out


def classify(status: int, headers: dict, body_text: str,
             expected_backend: str | None) -> tuple[bool, str | None]:
    """-> (correct, error_kind). Correct means the recorded answer's shape.

    A correct response is a 200 whose body is a JSON array of course
    objects carrying an `id`, served by the intended backend when one is
    declared. Anything else is one bucketed error kind, so the wrong
    backend, a status error and a parse error can never hide inside the
    latency numbers.
    """
    if status != 200:
        return False, "status=%d" % status
    served = headers.get(BACKEND_HEADER)
    if expected_backend is not None and served != expected_backend:
        return False, "wrong-backend(%s)" % served
    try:
        body = json.loads(body_text)
    except (ValueError, TypeError):
        return False, "parse"
    if not isinstance(body, list) or not body or not isinstance(body[0], dict) \
            or "id" not in body[0] or "name" not in body[0]:
        return False, "shape"
    return True, None


class PgLoadSampler(threading.Thread):
    """Sample `pg_stat_database` deltas for one database while a run lasts.

    Degradation is a result, not an exception: when the database is not
    reachable the summary records `available: false` with the reason, and
    the benchmark keeps going — the load numbers are absent, not invented.
    """

    def __init__(self, database_url: str, interval: float = 0.25):
        super().__init__(daemon=True)
        self.database_url = database_url
        self.interval = interval
        self.samples: list[dict] = []
        self.available = False
        self.reason: str | None = None
        self._finished = threading.Event()

    def run(self):
        try:
            import psycopg  # noqa: F401 - presence check only
        except ImportError:
            self.reason = "psycopg not installed"
            return
        try:
            connection = psycopg.connect(self.database_url, autocommit=True)
        except Exception as error:  # noqa: BLE001 - degradation is reported
            self.reason = "connect failed: %s" % type(error).__name__
            return
        self.available = True
        query = (
            "SELECT numbackends, xact_commit, xact_rollback, tup_returned "
            "FROM pg_stat_database WHERE datname = current_database()"
        )
        try:
            with connection.cursor() as cursor:
                while not self._finished.is_set():
                    cursor.execute(query)
                    numbackends, commit, rollback, returned = cursor.fetchone()
                    self.samples.append({
                        "ts": time.monotonic(),
                        "numbackends": numbackends,
                        "xact_commit": commit,
                        "xact_rollback": rollback,
                        "tup_returned": returned,
                    })
                    self._finished.wait(self.interval)
        except Exception as error:  # noqa: BLE001
            self.available = False
            self.reason = "query failed: %s" % type(error).__name__
            self.samples = []
        finally:
            connection.close()

    def stop(self) -> dict:
        self._finished.set()
        if self.is_alive() or self.ident is not None:
            self.join(timeout=5)
        summary = {"available": self.available, "samples": len(self.samples)}
        if self.reason:
            summary["reason"] = self.reason
        if len(self.samples) >= 2:
            first, last = self.samples[0], self.samples[-1]
            seconds = last["ts"] - first["ts"]
            summary.update({
                "numbackends_max": max(s["numbackends"] for s in self.samples),
                "xact_commit_per_s": round((last["xact_commit"] - first["xact_commit"]) / seconds, 2),
                "xact_rollback_per_s": round((last["xact_rollback"] - first["xact_rollback"]) / seconds, 2),
                "tup_returned_per_s": round((last["tup_returned"] - first["tup_returned"]) / seconds, 2),
            })
        return summary


def read_process_stats(pid: int) -> tuple[float, int]:
    """(cpu-seconds, rss-bytes) of a process from /proc, stdlib only."""
    with open("/proc/%d/stat" % pid) as handle:
        fields = handle.read().rsplit(")", 1)[1].split()
    utime, stime = int(fields[11]), int(fields[12])
    cpu = (utime + stime) / os.sysconf("SC_CLK_TCK")
    rss_pages = int(fields[21])
    return cpu, rss_pages * os.sysconf("SC_PAGE_SIZE")


def as_pid_list(value) -> list[int]:
    """The pids a caller named, as a list without duplicates.

    A tier is one process for the candidate and several for a tier that
    runs in a container, and both are accounted for the same way.
    """
    if value is None:
        return []
    if isinstance(value, (int, str)):
        value = [value]
    pids = []
    for pid in value:
        try:
            number = int(pid)
        except (TypeError, ValueError):
            continue
        if number > 0 and number not in pids:
            pids.append(number)
    return pids


class Bench:
    """The measurement core: one configuration against one URL."""

    def __init__(self, url: str, token: str, expected_backend: str | None,
                 concurrency: int, warmup: int, duration: float,
                 timeout: float, server_pids,
                 database_url: str | None,
                 opener=None, safe: bool = False):
        self.url = url.rstrip("/")
        self.token = token
        self.expected_backend = expected_backend
        self.concurrency = concurrency
        self.warmup = warmup
        self.duration = duration
        self.timeout = timeout
        # The processes that make up the tier being measured. A tier that
        # runs in a container is more than one process, and the CPU and
        # the memory of a tier are the CPU and the memory of all of them.
        self.server_pids = as_pid_list(server_pids)
        self.server_pid = self.server_pids[0] if self.server_pids else None
        self.database_url = database_url
        # The opener the requests go through. `None` is the diagnostic
        # path's own `urlopen`; the staging-safe lane passes an opener
        # that refuses redirects.
        self.opener = opener
        # Staging-safe: the endpoint, the served backend's raw value and
        # the request text never reach an artifact.
        self.safe = safe

    def fetch_once(self) -> tuple[int, dict, str, float]:
        request = urllib.request.Request(
            self.url + LISTING_PATH,
            headers={"Authorization": "Bearer %s" % self.token},
            method="GET",
        )
        send = (self.opener.open if self.opener is not None
                else urllib.request.urlopen)
        started = time.monotonic()
        try:
            with send(request, timeout=self.timeout) as response:
                return (response.status, {k.lower(): v for k, v in response.headers.items()},
                        response.read().decode("utf-8", "replace"),
                        (time.monotonic() - started) * 1000.0)
        except urllib.error.HTTPError as error:
            body = error.read().decode("utf-8", "replace")
            return (error.code, {k.lower(): v for k, v in error.headers.items()},
                    body, (time.monotonic() - started) * 1000.0)

    def warm_up(self) -> int:
        """How many warm-up requests answered 200 (the diagnostic path)."""
        ok = 0
        for _ in range(self.warmup):
            status, _, _, _ = self.fetch_once()
            if status == 200:
                ok += 1
        return ok

    def warm_up_counts(self) -> dict:
        """What the warm-up requests answered, counted by kind.

        The staging-safe lane needs to know whether the endpoint was
        answering correctly before the timed repeats start; a wrong
        backend during warm-up is a refusal, not a number.
        """
        counts = {"sent": 0, "ok": 0, "correct": 0, "wrong_backend": 0}
        for _ in range(self.warmup):
            try:
                status, headers, body, _ = self.fetch_once()
            except Exception:  # noqa: BLE001 - a failed warm-up is a count
                counts["sent"] += 1
                continue
            counts["sent"] += 1
            if status == 200:
                counts["ok"] += 1
            correct, kind = classify(status, headers, body, self.expected_backend)
            if correct:
                counts["correct"] += 1
            elif kind and kind.startswith("wrong-backend"):
                counts["wrong_backend"] += 1
        return counts

    def one_repeat(self, label: str, repeat: int, out_dir: Path | None,
                   log) -> dict:
        """One timed repeat; writes its JSONL when out_dir is given."""
        counters = {
            "sent": 0, "correct": 0, "wrong_backend": 0,
            "status_err": 0, "parse_err": 0, "shape_err": 0, "exc": 0,
        }
        rows: list[dict] = []
        latencies: list[float] = []
        backend_counts: dict[str, int] = {}
        lock = threading.Lock()
        stop_at = time.monotonic() + self.duration

        client_cpu_before = sum(os.times()[:4])
        sampler = (PgLoadSampler(self.database_url)
                   if self.database_url else None)
        if sampler:
            sampler.start()
        # The tier's processes are sampled across the whole window: the
        # CPU is the sum of what they spent and the memory is the peak of
        # what they held. A tier that runs in a container is several
        # processes and is accounted for exactly like a tier that is one.
        server_sampler = (ProcessSetSampler(self.server_pids)
                          if self.server_pids else None)
        if server_sampler:
            server_sampler.start()
        wall_before = time.monotonic()

        def worker():
            local_rows = []
            local_lat = []
            while time.monotonic() < stop_at:
                try:
                    status, headers, body, latency = self.fetch_once()
                    correct, kind = classify(status, headers, body,
                                             self.expected_backend)
                    error = None
                except Exception as caught:  # noqa: BLE001 - counted, not raised
                    status, latency = 0, (time.monotonic() - stop_at) * 1000.0
                    headers, body, correct, kind, error = {}, "", False, None, \
                        type(caught).__name__
                served = headers.get(BACKEND_HEADER)
                row = {
                    "lat_ms": round(latency, 3),
                    "status": status,
                    # The served backend is a response-controlled value: in
                    # staging-safe mode only a known label is published, and
                    # every other value becomes `unrecognized`.
                    "backend": safe_backend(served) if self.safe else served,
                    "correct": bool(correct),
                    "error": (safe_error_kind(kind) if self.safe else kind)
                    or error,
                }
                local_rows.append(row)
                if correct:
                    local_lat.append(latency)
            with lock:
                rows.extend(local_rows)
                latencies.extend(local_lat)
                for row in local_rows:
                    counters["sent"] += 1
                    backend_counts[row["backend"] or "none"] = \
                        backend_counts.get(row["backend"] or "none", 0) + 1
                    if row["correct"]:
                        counters["correct"] += 1
                    elif row["error"] == "parse":
                        counters["parse_err"] += 1
                    elif row["error"] == "shape":
                        counters["shape_err"] += 1
                    elif row["error"] and row["error"].startswith("wrong-backend"):
                        counters["wrong_backend"] += 1
                    elif row["error"] and row["error"].startswith("status="):
                        counters["status_err"] += 1
                    elif row["error"]:
                        counters["exc"] += 1

        threads = [threading.Thread(target=worker)
                   for _ in range(self.concurrency)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()

        wall = time.monotonic() - wall_before
        client_cpu = sum(os.times()[:4]) - client_cpu_before
        server_sample = server_sampler.stop() if server_sampler else None
        server_cpu = server_sample.get("cpu_s_total") if server_sample else None
        server_rss = (server_sample.get("peak_rss_mb_total")
                      if server_sample else None)
        pg = sampler.stop() if sampler else None

        if out_dir is not None:
            out_dir.mkdir(parents=True, exist_ok=True)
            path = out_dir / ("%s__r%d.jsonl" % (label, repeat))
            with path.open("w", encoding="utf-8") as handle:
                for row in rows:
                    handle.write(json.dumps(row, separators=(",", ":")) + "\n")

        correct = counters["correct"]
        result = {
            "label": label,
            "repeat": repeat,
            # The endpoint is not published in staging-safe mode.
            "url": REDACTED if self.safe else self.url,
            "path": LISTING_PATH,
            "expected_backend": self.expected_backend,
            "concurrency": self.concurrency,
            "warmup_requests": self.warmup,
            "duration_budget_s": self.duration,
            "wall_s": round(wall, 3),
            **counters,
            "backend_counts": backend_counts,
            "latency_ms_correct": percentiles(latencies),
            "correct_rps": round(correct / wall, 2) if wall and correct else 0.0,
            "client_cpu_s": round(client_cpu, 4),
            "server_cpu_s": round(server_cpu, 4) if server_cpu is not None else None,
            "server_peak_rss_mb": round(server_rss, 2)
            if server_rss is not None else None,
            "server_processes": len(self.server_pids),
            "server_sample_reason": (server_sample or {}).get("reason"),
            "cpu_s_per_1k_correct": round(server_cpu / correct * 1000.0, 4)
            if server_cpu is not None and correct else None,
            "pg": pg,
        }
        log("  %s r%d: correct=%d rps=%.1f p50=%.2fms p95=%.2fms p99=%.2fms "
            "cpu_s/1k=%s" % (
                label, repeat, correct, result["correct_rps"],
                result["latency_ms_correct"]["p50"],
                result["latency_ms_correct"]["p95"],
                result["latency_ms_correct"]["p99"],
                result["cpu_s_per_1k_correct"]))
        return result


def summarize(runs: list[dict]) -> dict:
    """Aggregate repeats of one configuration.

    The per-repeat PostgreSQL samples are kept, not dropped: the load a
    run put on the database is the one number that says whether the
    answer was cheap or expensive to produce, and a summary that kept
    only "was it available" could not show it. They are published per
    repeat, in repeat order, so a reader can see the deltas and not
    only their aggregate.

    Availability is reported, never assumed. A run with no database URL
    sampled nothing, and `pg_available` says so with a reason: the
    absence of a sample is not a load of zero.
    """
    latencies = [r["latency_ms_correct"] for r in runs]
    correct = sum(r["correct"] for r in runs)
    wall = sum(r["wall_s"] for r in runs)
    rps_values = [r["correct_rps"] for r in runs]
    server_cpu = [r["server_cpu_s"] for r in runs if r["server_cpu_s"] is not None]
    rss = [r["server_peak_rss_mb"] for r in runs if r["server_peak_rss_mb"] is not None]
    pg_samples = [r.get("pg") for r in runs]
    pg_available = bool(pg_samples) and all(
        sample is not None and sample.get("available") for sample in pg_samples)
    backend_counts: dict[str, int] = {}
    for run in runs:
        for key, count in (run.get("backend_counts") or {}).items():
            backend_counts[key] = backend_counts.get(key, 0) + count
    summary = {
        "label": runs[0]["label"],
        "url": runs[0]["url"],
        "expected_backend": runs[0]["expected_backend"],
        "repeats": len(runs),
        "sent": sum(r["sent"] for r in runs),
        "correct": correct,
        # Which backend answered, counted over the repeats. The compare
        # driver judges a tier on this: an answer that cannot be
        # attributed to a backend is not a measurement of anything.
        "backend_counts": backend_counts,
        "wrong_backend": sum(r["wrong_backend"] for r in runs),
        "status_err": sum(r["status_err"] for r in runs),
        "parse_err": sum(r["parse_err"] for r in runs),
        "shape_err": sum(r["shape_err"] for r in runs),
        "exc": sum(r["exc"] for r in runs),
        "wall_s_total": round(wall, 3),
        "correct_rps_mean": round(sum(rps_values) / len(rps_values), 2),
        "correct_rps_min": round(min(rps_values), 2),
        "correct_rps_max": round(max(rps_values), 2),
        "p50_ms": round(sum(l["p50"] for l in latencies) / len(latencies), 3),
        "p95_ms": round(sum(l["p95"] for l in latencies) / len(latencies), 3),
        "p99_ms": round(sum(l["p99"] for l in latencies) / len(latencies), 3),
        "max_ms": max(l["max"] for l in latencies),
        "server_cpu_s_total": round(sum(server_cpu), 4) if server_cpu else None,
        "cpu_s_per_1k_correct": round(sum(server_cpu) / correct * 1000.0, 4)
        if server_cpu and correct else None,
        "server_peak_rss_mb": max(rss) if rss else None,
        # How many processes the tier's numbers came from, and why they
        # are absent when they are absent. A tier that runs in a container
        # is several processes and all of them are counted.
        "server_processes": max([r.get("server_processes", 0) for r in runs],
                                 default=0),
        "server_sample_reason": next((r.get("server_sample_reason")
                                      for r in runs
                                      if r.get("server_sample_reason")), None),
        # The per-repeat PostgreSQL samples, in repeat order. A repeat
        # that sampled nothing contributes `null`, never a zero.
        "pg": pg_samples,
        "pg_available": pg_available,
        "raw_files": ["%s__r%d.jsonl" % (r["label"], r["repeat"]) for r in runs],
    }
    if not pg_available:
        summary["pg_reason"] = pg_reason(pg_samples)
    return summary


def pg_reason(pg_samples) -> str | None:
    """Why the PostgreSQL load numbers are absent; None when they are there."""
    if not pg_samples or all(sample is None for sample in pg_samples):
        return "no database URL was supplied, so no load was sampled"
    for sample in pg_samples:
        if sample is not None and not sample.get("available"):
            return sample.get("reason") or "the database was not reachable"
    return None


# --------------------------------------------------------------------------- #
# staging-safe mode: the helpers
# --------------------------------------------------------------------------- #

class RefuseRedirect(urllib.request.HTTPRedirectHandler):
    """A redirect handler that never follows a redirect.

    `redirect_request` returning None makes urllib raise the redirect as an
    HTTP error instead of replaying the request -- and the bearer token --
    against the location the response named.
    """

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        """Never build the replay request, so the token is never replayed."""
        return None


def strict_opener():
    """The opener the staging-safe lane uses: no redirect is ever followed."""
    return urllib.request.build_opener(RefuseRedirect())


def safe_backend(value):
    """The served backend as it may be published.

    Only the known backend labels survive. Every other value a response
    puts in `x-star-edge-backend` -- however harmless it looks -- becomes
    `unrecognized`, so no response-controlled text reaches an artifact.
    """
    if value is None:
        return None
    text = str(value)
    return text if text in ALLOWED_BACKEND_LABELS else UNRECOGNIZED_BACKEND


def safe_error_kind(kind):
    """The error kind with the served backend reduced to a safe label."""
    if kind is None:
        return None
    if kind.startswith("wrong-backend(") and kind.endswith(")"):
        served = kind[len("wrong-backend("):-1]
        return "wrong-backend(%s)" % (safe_backend(served) or "none")
    return kind


def scrub_text(text: str, secrets) -> str:
    """Remove the protected values, and anything URL-shaped, from a string."""
    for secret in secrets:
        if secret:
            text = text.replace(secret, REDACTED)
    text = re.sub(r"(?i)\bbearer\s+\S+", "Bearer " + REDACTED, text)
    text = re.sub(r"(?i)\b[a-z][a-z0-9+.-]*://[^\s\"'<>]+", REDACTED + "-url",
                  text)
    return text


def scrub_structure(value, secrets):
    """The same scrubbing over a JSON-shaped structure."""
    if isinstance(value, str):
        return scrub_text(value, secrets)
    if isinstance(value, dict):
        return {key: scrub_structure(item, secrets)
                for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [scrub_structure(item, secrets) for item in value]
    return value


class StagingSafeRefusal(Exception):
    """A refusal whose message carries no value it is about."""


def staging_safe_inputs(expected_backend):
    """(target, token, approved host) from the environment, or refuse.

    The endpoint and the credential are the protected environment's: they
    are read from the environment rather than the command line, so neither
    sits in the process table or in the command a summary records. The
    owner approves exactly one hostname, and the target has to name that
    hostname exactly -- a loopback target is no exception, it needs the
    owner's explicit approval too. Every check below is offline and runs
    before a single request is sent, and every refusal states what is
    wrong without ever repeating the value.
    """
    target = (os.environ.get(STAR_PERF_TARGET_URL_ENV) or "").strip()
    token = (os.environ.get(STAR_PERF_TOKEN_ENV) or "").strip()
    approved = (os.environ.get(STAR_PERF_APPROVED_HOST_ENV) or "").strip()

    if not approved:
        raise StagingSafeRefusal(
            "no owner-approved staging host was supplied in %s"
            % STAR_PERF_APPROVED_HOST_ENV)
    approved = approved.lower().rstrip(".")
    if any(bad in approved for bad in ("://", "/", ":", "*", " ", "\t")):
        raise StagingSafeRefusal(
            "the owner-approved staging host must be one bare hostname")
    if not expected_backend:
        raise StagingSafeRefusal(
            "--expected-backend is required: without it a wrong-backend "
            "answer cannot be told apart from a correct one")
    if expected_backend not in ALLOWED_BACKEND_LABELS:
        raise StagingSafeRefusal(
            "--expected-backend must be one of %s"
            % ", ".join(ALLOWED_BACKEND_LABELS))
    if not target:
        raise StagingSafeRefusal(
            "no staging target was supplied in %s" % STAR_PERF_TARGET_URL_ENV)
    if not token:
        raise StagingSafeRefusal(
            "no staging credential was supplied in %s" % STAR_PERF_TOKEN_ENV)
    if any(character.isspace() for character in token):
        raise StagingSafeRefusal(
            "the staging credential must be one bearer token without "
            "whitespace")
    try:
        parts = urlsplit(target)
    except ValueError:
        raise StagingSafeRefusal("the staging target is not a URL")
    if parts.scheme not in ("http", "https"):
        raise StagingSafeRefusal(
            "the staging target must be an http or https URL")
    if parts.username or parts.password:
        raise StagingSafeRefusal(
            "the staging target must not carry credentials in the URL")
    if parts.query or parts.fragment:
        raise StagingSafeRefusal(
            "the staging target must be a base URL without a query or a "
            "fragment")
    host = (parts.hostname or "").lower().rstrip(".")
    if not host:
        raise StagingSafeRefusal("the staging target has no host")
    if any(host == production or host.endswith("." + production)
           for production in PRODUCTION_HOSTS):
        raise StagingSafeRefusal(
            "the staging target names a known production host; staging-safe "
            "evidence must not come from production")
    if host != approved:
        raise StagingSafeRefusal(
            "the staging target does not name the owner-approved host")
    if parts.scheme != "https" and host not in LOOPBACK_HOSTS:
        raise StagingSafeRefusal(
            "the staging target must use HTTPS unless it is loopback")
    return target, token, approved


def staging_safe_failures(summary: dict) -> list[str]:
    """Why the staging-safe evidence is refused; empty means usable."""
    reasons = []
    sent = summary.get("sent", 0)
    correct = summary.get("correct", 0)
    if not sent:
        reasons.append("no request was measured")
    elif correct != sent:
        reasons.append("%d of %d measured requests were not correct"
                       % (sent - correct, sent))
    if summary.get("wrong_backend"):
        reasons.append("%d measured requests were served by the wrong backend"
                       % summary["wrong_backend"])
    warm = summary.get("warmup") or {}
    if warm.get("sent") and warm.get("correct") != warm.get("sent"):
        reasons.append("%d of %d warm-up requests were not correct"
                       % (warm["sent"] - warm["correct"], warm["sent"]))
    return reasons


# --------------------------------------------------------------------------- #
# compare mode: two tiers of one listing through one front edge
# --------------------------------------------------------------------------- #
# The comparison the owner asked for: the same listing, measured through
# the same front edge, once served by Rails and once served by star-http.
#
# The edge is the shipped `infra/star-edge/nginx.conf`, rendered with
# this run's own addresses under the same drift rule `star_edge_check.py`
# applies: every environment-specific directive carries a value that
# appears exactly once in the shipped file, and the driver asserts that
# before it substitutes anything. A drifted configuration refuses the
# run, because a driver that silently rendered something other than what
# staging runs would prove nothing.
#
# The driver renders and starts the edge itself rather than driving a
# deployed one. The two tiers differ by the allowlist file alone, and
# the allowlist is a file this run owns: flipping a tier in a deployed
# edge would change the posture of a live site to make a measurement,
# which no benchmark may do.
#
# Tier `canvas` is the shipped allowlist exactly as it ships, so the
# edge's default upstream (Rails) answers the listing. Tier `rust` is
# the same file with exactly one enabled pair, the pilot GET, so the
# listing reaches star-http. Nothing else differs: one nginx process,
# one listening port, the same upstreams, the identical request mix at
# the identical budget against the identical edge URL, and the edge is
# reloaded between the tiers.

SHIP_DIR = Path(__file__).resolve().parents[3] / "infra" / "star-edge"
SHIPPED_CONF = SHIP_DIR / "nginx.conf"
SHIPPED_MAP = SHIP_DIR / "enabled.map"

# The one pair the Rust tier enables. The method is part of the pair,
# the path is the listing's, and the value names the shipped upstream
# group -- not an address.
ENABLED_PAIR = '"~^GET %s$" star_edge_rust;' % LISTING_PATH

# The tiers, in the order they are measured, with the backend every
# answer of the tier has to carry.
COMPARE_TIERS = (("canvas", "canvas"), ("rust", "rust"))

# The metrics a delta is computed for, and the way each one reads.
DELTA_METRICS = (
    ("p50_ms", True),
    ("p95_ms", True),
    ("p99_ms", True),
    ("max_ms", True),
    ("correct_rps_mean", False),
    ("correct_rps_min", False),
    ("correct_rps_max", False),
    ("server_cpu_s_total", True),
    ("cpu_s_per_1k_correct", True),
    ("server_peak_rss_mb", True),
)

# --------------------------------------------------------------------------- #
# the network path a tier is measured over
# --------------------------------------------------------------------------- #
# A comparison is a statement about two applications. It is only one when the
# two tiers were measured over paths of the same shape: the same hops, the
# same distance from the edge and the same transport. One tier reached over a
# public tunnel and the other over loopback measures the tunnel: the gap
# between the two numbers is the tunnel's latency and the tunnel's throughput
# ceiling, not the two applications.
#
# So the driver describes each tier's path and refuses to publish a
# comparison when the two descriptions differ. The description names the
# class of every hop and never the address: the protected lane's upstream is
# the owner's endpoint, and it must not travel with the report.

PATH_LOOPBACK = "loopback"
PATH_PRIVATE = "private-network"
PATH_PUBLIC = "public-network"

# The networks that are near by definition: the RFC 1918 ranges, the
# link-local range and the IPv6 unique-local range. The list is written
# out rather than taken from `ipaddress.is_private`, which also counts
# the documentation ranges as private: a documentation address is not
# near, and calling it near would publish a comparison over two paths
# that are not the same.
PATH_PRIVATE_NETWORKS = tuple(
    ipaddress.ip_network(cidr) for cidr in (
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "169.254.0.0/16",
        "fc00::/7",
    )
)

PATH_EQUIVALENCE_RULE = (
    "a comparison needs the two tiers to be measured over paths of the same "
    "shape: the same hops, the same distance from the edge and the same "
    "transport"
)


def host_path_class(host: str) -> str:
    """The class of the host one hop names.

    A name that cannot be classified is treated as a public one. A host
    that is not provably near is not evidence that it is near, and treating
    it as near would publish a comparison over two paths that are not the
    same.
    """
    name = (host or "").strip().lower()
    if not name:
        return PATH_PUBLIC
    if name in ("localhost", "localhost.localdomain", "ip6-localhost"):
        return PATH_LOOPBACK
    try:
        address = ipaddress.ip_address(name)
    except ValueError:
        return PATH_PUBLIC
    if address.is_loopback:
        return PATH_LOOPBACK
    if any(address in network for network in PATH_PRIVATE_NETWORKS
           if address.version == network.version):
        return PATH_PRIVATE
    return PATH_PUBLIC


def tier_network_path(upstream_url: str, via_bridge: bool = False) -> dict:
    """The path the edge takes to reach one tier's backend.

    `via_bridge` says the edge reaches the backend through the runner-local
    bridge, which is one more hop and, when the backend is the owner's
    approved instance, one more transport.
    """
    parts = urlsplit(upstream_url or "")
    hops = []
    if via_bridge:
        hops.append({"hop": "bridge", "host_class": PATH_LOOPBACK,
                     "tls": False})
    hops.append({"hop": "upstream",
                 "host_class": host_path_class(parts.hostname or ""),
                 "tls": parts.scheme == "https"})
    return {"hops": hops}


def path_shape(path: dict) -> list:
    """The shape of a path: what makes two paths the same path."""
    return [(hop.get("hop"), hop.get("host_class"), bool(hop.get("tls")))
            for hop in ((path or {}).get("hops") or [])]


def paths_equivalent(left: dict, right: dict) -> bool:
    """Whether two tiers were measured over paths of the same shape."""
    return path_shape(left) == path_shape(right)

# --------------------------------------------------------------------------- #
# the protected comparison lane
# --------------------------------------------------------------------------- #
# The protected lane measures the same two tiers, but against the owner's
# real Rails instance. Its endpoint, the Rails credential, the one host the
# owner approves and the candidate's own credential are the protected
# environment's settings, and they are read from the environment: none of
# them is a command-line argument, so none of them sits in the process
# table or in a command a summary records.
#
# The two tiers carry SEPARATE credentials. The Rails tier carries the Rails
# credential; the Rust tier carries the candidate's own credential. One
# credential for both would hand the owner's bearer token to the candidate
# and the candidate's token to the owner's instance, so the lane refuses to
# run when the two are the same value, and the bridge in front of the
# approved endpoint refuses any request that does not carry the Rails
# credential.

RAILS_BASE_URL_ENV = "RAILS_BASE_URL"
RAILS_TOKEN_ENV = "RAILS_TOKEN"
RAILS_STAGING_HOST_ENV = "RAILS_STAGING_HOST"
RUST_CANDIDATE_TOKEN_ENV = "RUST_CANDIDATE_TOKEN"

# The protected environment the settings live in, and the repository the
# commands that set them name.
PROTECTED_ENVIRONMENT = "performance-staging"
DEFAULT_REPOSITORY = "M4N0J-KUM4R/star-labs"

# Every protected setting the lane needs: its name, whether the environment
# holds it as a secret or as a variable, and what it is for. The names are
# the ones the strict release gate already uses, so the owner configures
# the environment once and both lanes read it.
PROTECTED_SETTINGS = (
    (RAILS_BASE_URL_ENV, "secret",
     "the approved Rails staging endpoint"),
    (RAILS_TOKEN_ENV, "secret",
     "the Rails staging credential"),
    (RAILS_STAGING_HOST_ENV, "variable",
     "the one host the owner approves for the comparison"),
    (RUST_CANDIDATE_TOKEN_ENV, "secret",
     "the Rust candidate's own credential"),
)

# The bridge's own settings: the endpoint it fronts and the one credential
# it accepts. They are the environment's too, and they reach the bridge
# process through its environment rather than through its command line.
BRIDGE_UPSTREAM_ENV = "PERF_BRIDGE_UPSTREAM"
BRIDGE_TOKEN_ENV = "PERF_BRIDGE_TOKEN"

# The bridge's own liveness path and the header that names its failures.
# The edge answers its own `/health`; the bridge does the same, so a
# caller can tell a bridge that is up from one that is not.
BRIDGE_HEALTH_PATH = "/__bridge_health"
BRIDGE_ERROR_HEADER = "x-star-edge-bridge-error"

# The headers a proxy must not carry from one hop to the next.
HOP_BY_HOP_HEADERS = frozenset({
    "connection", "keep-alive", "proxy-authenticate", "proxy-authorization",
    "te", "trailer", "transfer-encoding", "upgrade", "content-length",
})


class CompareRefusal(Exception):
    """A refusal whose message names no value it is about."""


def active_map_entries(text: str) -> list[str]:
    """The allowlist entries a map file actually enables.

    A comment line is not an entry and a blank line is not an entry:
    the shipped allowlist ships with the pilot pair present but
    commented out, and the Rails tier is the tier in which nothing is
    enabled.
    """
    return [
        line.strip()
        for line in text.splitlines()
        if line.strip() and not line.strip().startswith("#")
    ]


def render_edge_conf(shipped: str, replacements: dict[str, str]) -> str:
    """The shipped configuration with this run's addresses substituted.

    Every substituted literal must appear exactly once in the shipped
    file: a missing one means the shipped configuration changed and this
    driver has to be updated, and a repeated one means the substitution
    would be wrong. Refusing to run on drift is the point, and it is the
    rule `star_edge_check.py` applies to the same file.
    """
    text = shipped
    for literal, value in replacements.items():
        count = text.count(literal)
        if count != 1:
            raise CompareRefusal(
                "the shipped edge configuration could not be rendered: "
                "`%s` appears %d times, exactly once expected -- the "
                "configuration and this driver have drifted" % (literal, count))
        text = text.replace(literal, value)
    return text


def edge_replacements(prefix: Path, edge_port: int, rails_address: str,
                      rust_address: str) -> dict[str, str]:
    """The substitutions this run makes to the shipped configuration.

    Every key is a literal of the shipped file and every key appears
    there exactly once: `render_edge_conf` refuses the run otherwise,
    and a test pins that this list still matches the shipped file, so a
    configuration change cannot silently leave the driver rendering
    something other than what staging runs.
    """
    return {
        "listen 8081;": "listen %d;" % edge_port,
        "server canvas.internal:3000;": "server %s;" % rails_address,
        "server 127.0.0.1:8080;": "server %s;" % rust_address,
        "include /etc/star-edge/enabled.map;": "include %s/enabled.map;" % prefix,
        "pid /run/star-edge/nginx.pid;": "pid %s/nginx.pid;" % prefix,
        "error_log /var/log/star-edge/error.log;": (
            "error_log %s/error.log;" % prefix),
        "access_log /var/log/star-edge/access.log;": (
            "access_log %s/access.log;" % prefix),
        "client_body_temp_path /var/lib/star-edge/body;": (
            "client_body_temp_path %s/body;" % prefix),
        "proxy_temp_path /var/lib/star-edge/proxy;": (
            "proxy_temp_path %s/proxy;" % prefix),
        "fastcgi_temp_path /var/lib/star-edge/fastcgi;": (
            "fastcgi_temp_path %s/fastcgi;" % prefix),
        "uwsgi_temp_path /var/lib/star-edge/uwsgi;": (
            "uwsgi_temp_path %s/uwsgi;" % prefix),
        "scgi_temp_path /var/lib/star-edge/scgi;": (
            "scgi_temp_path %s/scgi;" % prefix),
    }


def upstream_address(url: str) -> str:
    """The `host:port` an nginx upstream block names for a base URL.

    The shipped edge proxies plain HTTP upstreams
    (`proxy_pass http://$star_edge_upstream;`), so an upstream has to
    be a plain http URL: an https instance is reached through TLS
    termination in front of the edge, not through the edge itself. The
    port is explicit because an upstream block names one.

    This says nothing about whether the instance answers, or answers
    correctly; that is what the tier's own measurement is for.
    """
    try:
        parts = urlsplit(url)
    except ValueError:
        raise CompareRefusal("the upstream is not a URL")
    if parts.scheme != "http":
        raise CompareRefusal(
            "the upstream must be a plain http URL: the shipped edge "
            "proxies plain HTTP upstreams, so an https instance has to be "
            "reached through TLS termination in front of the edge")
    if parts.path not in ("", "/") or parts.query or parts.fragment:
        raise CompareRefusal(
            "the upstream must be a base URL without a path, a query or a "
            "fragment")
    try:
        port = parts.port or 80
    except ValueError:
        raise CompareRefusal("the upstream names no valid port")
    if not parts.hostname:
        raise CompareRefusal("the upstream names no host")
    return "%s:%d" % (parts.hostname, port)


def tier_allowlist(tier: str) -> str:
    """The allowlist a tier is served with.

    The Rails tier is the shipped allowlist exactly as it ships, so the
    edge's default upstream answers the listing. The Rust tier is the
    same file with exactly one enabled pair, the pilot GET, so the
    listing reaches star-http and nothing else does.
    """
    shipped = SHIPPED_MAP.read_text(encoding="utf-8")
    if tier == "canvas":
        return shipped
    if tier == "rust":
        return shipped + ENABLED_PAIR + "\n"
    raise CompareRefusal("unknown tier %r" % tier)


def wait_for_url(url: str, timeout: float) -> bool:
    """Wait until a URL answers; False when it did not answer in time."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2.0):
                return True
        except urllib.error.HTTPError:
            return True
        except Exception:  # noqa: BLE001 - not up yet
            time.sleep(0.25)
    return False


def wait_for_backend(base_url: str, expected: str, timeout: float,
                     opener=None) -> bool:
    """Wait until the edge answers with the tier's backend.

    nginx reloads asynchronously: the worker that answers right after a
    reload may still be the old one, so timing a tier before the edge
    has switched would measure the other backend under this tier's
    name. The request carries no credential, and the answer is only
    read for its backend header.

    The stamp is read from an error answer as well. The edge stamps
    every answer it routes -- `add_header ... always` -- and the
    backends answer an unauthenticated request with 401 or 403, not
    with 200. Waiting for a 2xx would wait forever on a tier that
    routes correctly, and the tier would be reported unavailable when
    it is in fact being served by the right backend.
    """
    send = opener.open if opener is not None else urllib.request.urlopen
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        headers: dict = {}
        try:
            request = urllib.request.Request(base_url + LISTING_PATH,
                                             method="GET")
            with send(request, timeout=2.0) as response:
                headers = {k.lower(): v for k, v in response.headers.items()}
        except urllib.error.HTTPError as error:
            headers = ({k.lower(): v for k, v in error.headers.items()}
                       if error.headers else {})
        except Exception:  # noqa: BLE001 - not switched yet
            pass
        if headers.get(BACKEND_HEADER) == expected:
            return True
        time.sleep(0.25)
    return False


def upstream_reachable(url: str, timeout: float, opener=None) -> tuple:
    """Whether an upstream answers at all, and why it did not when it did not.

    An upstream that refuses the connection or times out is unreachable.
    An upstream that answers with a status is reachable, whatever that
    status is. The distinction is what separates "the tier could not be
    run" from "the tier ran and answered wrongly".
    """
    send = opener.open if opener is not None else urllib.request.urlopen
    try:
        request = urllib.request.Request(url + LISTING_PATH, method="GET")
        with send(request, timeout=timeout) as response:
            response.read()
        return True, None
    except urllib.error.HTTPError:
        return True, None
    except Exception as error:  # noqa: BLE001 - the kind is the report
        return False, type(error).__name__


def proc_children(proc_root: Path = Path("/proc")) -> dict[int, list[int]]:
    """The children every process on this host has, read from /proc.

    The parent is read from the same `/proc/<pid>/stat` the CPU accounting
    reads, so the tree it describes is the kernel's own: the processes of a
    container are the descendants of the container's init process on the
    host.
    """
    children: dict[int, list[int]] = {}
    try:
        entries = sorted(proc_root.iterdir())
    except OSError:
        return children
    for entry in entries:
        if not entry.name.isdigit():
            continue
        try:
            text = (entry / "stat").read_text(encoding="utf-8")
        except OSError:
            continue
        fields = text.rsplit(")", 1)[-1].split()
        if len(fields) < 2:
            continue
        try:
            parent = int(fields[1])
        except ValueError:
            continue
        children.setdefault(parent, []).append(int(entry.name))
    return children


def child_pids(parent_pid: int, proc_root: Path = Path("/proc")) -> list[int]:
    """The pids whose parent is `parent_pid`.

    nginx forks its workers, so the footprint of the edge is the master
    plus the workers, not the master alone. The parent is read from the
    same `/proc/<pid>/stat` the CPU accounting reads, and a platform
    without `/proc` has no children to find and says so with an empty
    list rather than an exception.
    """
    return proc_children(proc_root).get(parent_pid, [])


def descendant_pids(root_pid: int, proc_root: Path = Path("/proc")) -> list[int]:
    """Every process below a pid, breadth first.

    A container's application processes are the descendants of the
    container's init process: `docker inspect` reports the init's pid on
    the host, and the host's own /proc knows which processes are below it.
    That set is how the CPU and the memory of a tier that runs in a
    container are accounted for on the host that runs the benchmark.
    """
    children = proc_children(proc_root)
    found: list[int] = []
    queue = [root_pid]
    seen = {root_pid}
    while queue:
        current = queue.pop(0)
        for child in children.get(current, []):
            if child in seen:
                continue
            seen.add(child)
            found.append(child)
            queue.append(child)
    return found


class ProcessSetSampler:
    """Sample a set of processes' CPU and RSS across one measurement window.

    The edge is several processes: the nginx master, its workers, the
    Rails instance and star-http. The footprint of the cutover posture
    is the sum over all of them, so the sampler takes a set of pids
    rather than one. Each pid's CPU-seconds come from the same
    `/proc/<pid>/stat` reading the single-process accounting uses, so
    the two are comparable; the RSS is sampled repeatedly and the peak
    is kept, because the footprint of a stack is its high-water mark.

    A pid that cannot be read -- it exited, or the platform has no
    `/proc` -- leaves the total unavailable with its reason. It never
    contributes a zero: a total over the processes that happened to be
    readable would understate the footprint and read as a measurement.
    """

    def __init__(self, pids, interval: float = 0.2, reader=read_process_stats):
        """The pids to watch, the interval between samples and the reader.

        The reader is a parameter so that the accounting can be proved
        without a `/proc`: the tests hand it a table of readings and
        check the arithmetic the real reader produces.
        """
        self.pids = [pid for pid in dict.fromkeys(pids) if pid]
        self.interval = interval
        self.reader = reader
        self._before: dict[int, float] = {}
        self._peak: dict[int, int] = {}
        self._reason: str | None = None
        self._finished = threading.Event()
        self._thread: threading.Thread | None = None

    def _read(self, pid: int):
        """(cpu-seconds, rss-bytes) of a pid, or None when it cannot be read."""
        try:
            return self.reader(pid)
        except (OSError, ValueError, IndexError) as error:
            if self._reason is None:
                self._reason = "pid %d could not be read: %s" % (
                    pid, type(error).__name__)
            return None

    def start(self) -> None:
        """Take the opening snapshot and start sampling."""
        self._before = {}
        self._peak = {}
        for pid in self.pids:
            reading = self._read(pid)
            if reading is None:
                continue
            cpu, rss = reading
            self._before[pid] = cpu
            self._peak[pid] = rss
        self._thread = threading.Thread(target=self._loop, daemon=True)
        self._thread.start()

    def _loop(self) -> None:
        """Keep the peak RSS current until the window closes.

        Only the peak is tracked here: the CPU is read at the two ends
        of the window, because a CPU total is a difference and a
        difference sampled in the middle would be counted twice.
        """
        while not self._finished.is_set():
            for pid in self.pids:
                reading = self._read(pid)
                if reading is not None:
                    self._peak[pid] = max(self._peak.get(pid, 0), reading[1])
            self._finished.wait(self.interval)

    def stop(self) -> dict:
        """The window's CPU deltas, the peak RSS and the totals."""
        self._finished.set()
        if self._thread is not None:
            self._thread.join(timeout=5)
        processes: dict[str, dict] = {}
        cpu_total = 0.0
        rss_total = 0
        complete = bool(self.pids)
        for pid in self.pids:
            reading = self._read(pid)
            before = self._before.get(pid)
            peak = self._peak.get(pid)
            if reading is None or before is None or peak is None:
                complete = False
                processes[str(pid)] = {"available": False, "cpu_s": None,
                                       "peak_rss_mb": None}
                continue
            delta = round(reading[0] - before, 4)
            processes[str(pid)] = {
                "available": True,
                "cpu_s": delta,
                "peak_rss_mb": round(peak / 2**20, 2),
            }
            cpu_total += delta
            rss_total += peak
        summary = {
            "available": complete,
            "pids": list(self.pids),
            "processes": processes,
            "cpu_s_total": round(cpu_total, 4) if complete else None,
            "peak_rss_mb_total": round(rss_total / 2**20, 2) if complete else None,
        }
        if not complete:
            summary["reason"] = self._reason or (
                "no process was sampled" if not self.pids
                else "one of the sampled processes could not be measured")
        return summary


def tier_verdict(tier: dict) -> dict:
    """Whether a measured tier is usable, and why it is not when it is not.

    A tier is usable only when every answer it measured carried the
    backend that tier was meant to exercise. The edge stamps every
    routed answer, so a missing stamp means the answer cannot be
    attributed to any backend at all: the tier is unavailable, never a
    pass. A stamp naming the other backend is a failure, not an
    absence -- the edge decided, and it decided wrongly.

    The correctness of the answers themselves is the existing filter's
    verdict; this only says which backend answered.
    """
    expected = tier.get("expected_backend")
    sent = tier.get("sent", 0)
    correct = tier.get("correct", 0)
    counts = tier.get("backend_counts") or {}
    missing = counts.get("none", 0)
    failures: list[str] = []
    if not sent:
        return {"status": "unavailable",
                "failures": ["no request was measured"]}
    if missing == sent:
        return {"status": "unavailable",
                "failures": ["no answer carried the %s header, so no answer "
                             "could be attributed to a backend"
                             % BACKEND_HEADER]}
    if missing:
        failures.append("%d of %d answers carried no %s header"
                        % (missing, sent, BACKEND_HEADER))
    attributed = sorted(key for key in counts if key != "none")
    if attributed != [expected]:
        failures.append("the tier answered by %s instead of %s"
                        % (", ".join(attributed) or "no backend", expected))
    if tier.get("wrong_backend"):
        failures.append("%d answers were served by the wrong backend"
                        % tier["wrong_backend"])
    if correct != sent:
        failures.append("%d of %d measured answers were not correct"
                        % (sent - correct, sent))
    return {"status": "failed" if failures else "ok", "failures": failures}


def compare_delta(canvas: dict, rust: dict) -> dict:
    """The difference between the two tiers, metric by metric.

    The delta is always `rust - canvas`, so a sign has a meaning: a
    negative latency delta says the Rust tier was faster, a negative
    CPU delta says it was cheaper. `lower_is_better` says how each
    metric is to be read. A metric one side could not measure has no
    delta and says which side was missing; it is never a zero.

    A delta is a difference between two measurements, not a cause: it
    says what the two tiers did, not why.
    """
    delta = {"definition": "rust - canvas", "metrics": {}}
    for key, lower_is_better in DELTA_METRICS:
        left = canvas.get(key)
        right = rust.get(key)
        entry = {"canvas": left, "rust": right, "lower_is_better": lower_is_better}
        if left is None or right is None:
            entry["delta"] = None
            entry["percent"] = None
            entry["reason"] = ("the %s tier could not measure %s"
                               % ("canvas" if left is None else "rust", key))
        else:
            entry["delta"] = round(right - left, 4)
            entry["percent"] = (round((right - left) / left * 100.0, 2)
                                if left else None)
        delta["metrics"][key] = entry
    return delta


def combined_footprint(sample: dict, window: str, correct: int,
                       components: dict) -> dict:
    """The footprint of the whole edge with both stacks up.

    The cutover posture keeps Rails up as the fallback while star-http
    takes the pilot route, so the footprint that matters is the sum over
    every process in front of the user: the nginx master, its workers,
    Rails and star-http. The window is the Rust tier's, because that is
    the posture the owner is deciding about; the Rails tier's own
    window is published beside it.

    `components` names what each part of the stack is and whether it was
    measured here. A part that is not on this host -- a Rails instance
    in another data centre, say -- cannot be in the total, and the row
    says so instead of quietly summing the parts that happen to be
    local. A total over the measurable parts would read as the footprint
    of the whole stack, and it is not.

    A part that could not be sampled leaves the total unavailable with
    its reason: a sum over the processes that happened to be readable
    would understate the footprint and read as a measurement.
    """
    unmeasured = sorted(name for name, part in components.items()
                        if not part.get("measured"))
    available = bool(sample.get("available")) and not unmeasured
    footprint = {
        "label": "combined_edge_rails_rust",
        "window": window,
        "available": available,
        "components": components,
        "processes": sample.get("processes", {}),
        "pids": sample.get("pids", []),
        "cpu_s_total": sample.get("cpu_s_total") if available else None,
        "peak_rss_mb_total": (sample.get("peak_rss_mb_total")
                              if available else None),
    }
    if not available:
        footprint["reason"] = (
            "not measured on this host: %s" % ", ".join(unmeasured)
            if unmeasured else
            (sample.get("reason")
             or "one of the processes could not be sampled"))
        footprint["cpu_s_per_1k_correct"] = None
    elif correct:
        footprint["cpu_s_per_1k_correct"] = round(
            sample["cpu_s_total"] / correct * 1000.0, 4)
    else:
        footprint["cpu_s_per_1k_correct"] = None
    return footprint


def protected_values(token, endpoints, include_host: bool = True) -> list[str]:
    """The strings the compare driver must never publish.

    The bearer tokens and the Rails endpoint are the values that could
    carry a secret out of a run. The Rails endpoint is listed in every
    form it can appear in: the whole URL, the URL without its trailing
    slash, the host and port, and the host alone.

    `token` is one token or a list of them: the protected lane gives the
    two tiers two credentials, and both are protected values.

    `include_host` drops the bare host from the list. The local lane
    measures a Rails tier that the run itself owns on the runner's own
    loopback, and the bare host of a loopback address is the address of
    every other upstream in the run as well: scrubbing it would blank the
    candidate's own address and the edge's own address out of the
    published payload and make the report say nothing about the paths it
    measured.
    """
    tokens = [token] if isinstance(token, str) else list(token)
    values = [value for value in tokens if value]
    for endpoint in endpoints:
        if not endpoint:
            continue
        values.append(endpoint)
        values.append(endpoint.rstrip("/"))
        parts = urlsplit(endpoint)
        if parts.netloc:
            values.append(parts.netloc)
        if include_host and parts.hostname:
            values.append(parts.hostname)
    return [value for value in values if value]


def scrub_protected_values(value, secrets):
    """Remove the protected values from every published string.

    The staging-safe lane scrubs anything URL-shaped, because nothing in
    that lane may name an endpoint. The compare driver publishes the
    edge's own loopback URL on purpose -- both tiers were measured
    against it, and that identity is the point of the comparison -- so
    here only the protected values are removed: the bearer token and
    the Rails endpoint. A bearer token that reached a string without its
    name is scrubbed too.
    """
    if isinstance(value, str):
        text = value
        for secret in secrets:
            if secret:
                text = text.replace(secret, REDACTED)
        return re.sub(r"(?i)\bbearer\s+\S+", "Bearer " + REDACTED, text)
    if isinstance(value, dict):
        return {key: scrub_protected_values(item, secrets)
                for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [scrub_protected_values(item, secrets) for item in value]
    return value


def find_leaks(payload, secrets) -> list[str]:
    """Which of the protected values survived into a published payload.

    The scrubber is the first line; this is the check that says it
    worked. A payload that still carries the token or the Rails endpoint
    is not published at all.
    """
    text = json.dumps(payload, default=str)
    return [secret for secret in secrets if secret and secret in text]


# --------------------------------------------------------------------------- #
# the protected comparison lane: its settings, its bridge, its parity gate
# --------------------------------------------------------------------------- #

def protected_setting_command(name: str, kind: str) -> str:
    """The command that puts one protected setting where the lane reads it.

    The command names the setting, the environment it belongs to and the
    repository it goes into, so the owner can run it rather than read a
    diagnosis. It carries no value: the value is what the owner types
    into the command.
    """
    repo = os.environ.get("GITHUB_REPOSITORY") or DEFAULT_REPOSITORY
    if kind == "variable":
        return ("gh variable set %s --env %s --repo %s"
                % (name, PROTECTED_ENVIRONMENT, repo))
    return ("gh secret set %s --env %s --repo %s"
            % (name, PROTECTED_ENVIRONMENT, repo))


def missing_protected_settings(environ=None) -> list[tuple[str, str, str]]:
    """(name, kind, purpose) for every protected setting that is not set.

    The names are the settings' names, never their values: a missing
    setting has no value, and a present one's value is the owner's
    secret.
    """
    source = os.environ if environ is None else environ
    return [(name, kind, purpose)
            for name, kind, purpose in PROTECTED_SETTINGS
            if not (source.get(name) or "").strip()]


def protected_settings_refusal(environ=None) -> str | None:
    """Why the protected lane cannot run; None means it can.

    Every missing setting is named and the exact command that sets it is
    given, so the owner can run the command instead of reading a
    diagnosis. A setting that is present is never repeated here: its
    value is the owner's secret.
    """
    missing = missing_protected_settings(environ)
    if not missing:
        return None
    lines = ["the protected comparison lane is missing %d protected setting(s) "
             "of the %s environment:" % (len(missing), PROTECTED_ENVIRONMENT)]
    for name, kind, purpose in missing:
        lines.append("  %s (%s): %s" % (name, kind, purpose))
        lines.append("    set it with: %s"
                     % protected_setting_command(name, kind))
    return "\n".join(lines)


def approved_endpoint_refusal(url: str, approved_host: str) -> str | None:
    """Why the approved endpoint may not be used; None means it may.

    The same rules the strict release gate applies, repeated here so
    this tool stays standalone: the endpoint has to be HTTPS, it has to
    name exactly the one host the owner approved, and it may not carry
    credentials, a query or a fragment.
    """
    if not url or not url.strip():
        return "no Rails staging endpoint was supplied"
    try:
        parts = urlsplit(url.strip())
    except ValueError:
        return "the Rails staging endpoint is not a URL"
    if parts.scheme != "https":
        return ("the Rails staging endpoint must use HTTPS: the approved "
                "instance is reached over TLS")
    if not parts.netloc:
        return "the Rails staging endpoint has no host"
    if parts.username or parts.password:
        return "the Rails staging endpoint must not carry credentials in the URL"
    if parts.query or parts.fragment:
        return ("the Rails staging endpoint must be a base URL without a "
                "query or a fragment")
    host = (parts.hostname or "").lower().rstrip(".")
    if not host:
        return "the Rails staging endpoint has no host"
    if not approved_host or not approved_host.strip():
        return ("no owner-approved Rails staging host was supplied (%s)"
                % RAILS_STAGING_HOST_ENV)
    approved = approved_host.strip().lower().rstrip(".")
    if any(bad in approved for bad in ("://", "/", ":", "*", " ", "\t")):
        return "the owner-approved Rails staging host must be one bare hostname"
    if host != approved:
        return ("the Rails staging endpoint does not name the owner-approved "
                "host")
    if any(host == production or host.endswith("." + production)
           for production in PRODUCTION_HOSTS):
        return "the Rails staging endpoint names a known production host"
    return None


def credential_separation_refusal(rails_token: str, rust_token: str) -> str | None:
    """Why the two tiers may not share a credential; None means they may.

    The two tiers answer from two stacks with two credentials. One
    credential for both would hand the owner's Rails bearer token to the
    candidate and the candidate's token to the owner's instance, so the
    lane refuses before it starts anything.
    """
    if rails_token and rust_token and rails_token == rust_token:
        return ("the Rails credential and the Rust candidate's credential are "
                "the same value: the two tiers must carry separate "
                "credentials (%s and %s)"
                % (RAILS_TOKEN_ENV, RUST_CANDIDATE_TOKEN_ENV))
    return None


def parity_gate(report_path) -> tuple[bool, str]:
    """Whether a parity report proves that the two live backends agree.

    The report is the strict release verdict of the equivalence checker:
    it names the two live backends, the number of differences each one
    has against the recorded case, a categorical result, and it says that
    the answers were live. A report that does not say that is not a
    parity proof, and the lane measures nothing without one: a
    measurement taken against two backends that do not agree is not a
    comparison.

    The oracle equivalence verdict is accepted too. It is the same
    evidence from the other side: it compares the candidate's live
    answer and the live pinned Rails instance's answer against the
    recorded case, and it also says whether the two live answers match
    each other.
    """
    if report_path is None:
        return False, ("no parity report was supplied: the lane measures "
                       "nothing until the live parity check has passed")
    try:
        report = json.loads(Path(report_path).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False, "the parity report could not be read"
    if not isinstance(report, dict):
        return False, "the parity report is not a verdict"
    if report.get("mode") not in ("strict_release", "oracle_equivalence"):
        return False, ("the parity report is neither a strict release "
                       "verdict nor an oracle equivalence verdict")
    if report.get("evidence") != "live_responses_only":
        return False, "the parity report did not compare live answers"
    if report.get("recorded_body_used_as_answer") is not False:
        return False, ("the parity report used the recording as an answer in "
                       "place of a live one")
    verdicts = {entry.get("backend"): entry
                for entry in report.get("verdicts") or []
                if isinstance(entry, dict)}
    for backend in ("Rust", "Rails"):
        entry = verdicts.get(backend)
        if entry is None:
            return False, ("the parity report carries no verdict for the %s "
                           "backend" % backend)
        if entry.get("result") != "equivalent":
            return False, ("the %s live answer did not match the recorded "
                           "case (%s)" % (backend, entry.get("result")))
    pair = verdicts.get("Rust-vs-Rails")
    if pair is not None and pair.get("result") != "equivalent":
        return False, ("the two live answers did not match each other (%s)"
                       % pair.get("result"))
    return True, ""


def bearer_of(header_value) -> str:
    """The bearer a request carries, or an empty string."""
    if not header_value:
        return ""
    parts = str(header_value).split(None, 1)
    if len(parts) != 2 or parts[0].lower() != "bearer":
        return ""
    return parts[1].strip()


class HttpsForwarder:
    """One verified TLS session to the approved endpoint.

    The certificate is verified against the system trust store and the
    hostname has to match the endpoint: the owner's bearer token travels
    over this session, and an unverified one would hand it to whoever
    answered.
    """

    def __init__(self, upstream: str, timeout: float = 10.0, context=None):
        self.upstream = upstream.rstrip("/")
        parts = urlsplit(self.upstream)
        self.host = parts.hostname
        self.port = parts.port or 443
        self.netloc = parts.netloc
        self.timeout = timeout
        self.context = (context if context is not None
                        else ssl.create_default_context())
        self._local = threading.local()

    def connection(self):
        """This thread's session, opened on first use and kept alive."""
        connection = getattr(self._local, "connection", None)
        if connection is None:
            connection = http.client.HTTPSConnection(
                self.host, self.port, timeout=self.timeout,
                context=self.context)
            self._local.connection = connection
        return connection

    def forward(self, method, path, headers, body):
        """(status, headers, body) of the approved endpoint's answer."""
        send_headers = {}
        for name, value in (headers or {}).items():
            lowered = name.lower()
            if lowered in HOP_BY_HOP_HEADERS or lowered == "host":
                continue
            send_headers[name] = value
        # The approved instance answers as itself: the edge forwards the
        # host the client used, which is the runner's loopback address.
        send_headers["Host"] = self.netloc
        last = None
        for _attempt in (1, 2):
            connection = self.connection()
            try:
                connection.request(method, path, body=body or None,
                                   headers=send_headers)
                response = connection.getresponse()
                payload = response.read()
                answer = [(name, value)
                          for name, value in response.getheaders()
                          if name.lower() not in HOP_BY_HOP_HEADERS]
                return response.status, answer, payload
            except (http.client.HTTPException, OSError) as error:
                # A session the server closed is opened again once; a
                # broken one is replaced.
                last = error
                self._local.connection = None
                try:
                    connection.close()
                except Exception:  # noqa: BLE001 - it is already broken
                    pass
        raise last


class TlsBridge:
    """A loopback bridge from the edge's plain HTTP to an HTTPS endpoint.

    The shipped edge proxies plain HTTP upstreams
    (`proxy_pass http://$star_edge_upstream;`) and the owner's approved
    Rails instance is HTTPS, so the edge cannot reach it as it ships.
    The bridge is the TLS hop the edge does not make: it listens on
    loopback in plain HTTP, opens a verified TLS session to the approved
    endpoint, and forwards the request and the answer.

    It is private to the run. It binds 127.0.0.1 only, it forwards to
    one endpoint only, and the driver starts and stops it. The endpoint
    and the credential reach it through its environment, never through
    its command line.

    It also keeps the two credentials apart: a request that carries any
    bearer other than the Rails credential is refused rather than
    forwarded, so the candidate's own credential cannot reach the
    owner's instance even if the edge routes a tier wrongly.
    """

    def __init__(self, upstream: str, token: str, port: int, forwarder=None,
                 timeout: float = 10.0):
        self.upstream = upstream
        self.token = token
        self.port = port
        self.forwarder = (forwarder if forwarder is not None
                          else HttpsForwarder(upstream, timeout=timeout))
        self.requests = 0
        self.refused = 0
        self.last_error = None
        self.server = None
        self.thread = None
        bridge = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_GET(self):  # noqa: N802 - the http.server API
                bridge.handle(self)

            def do_POST(self):  # noqa: N802 - the http.server API
                bridge.handle(self)

            def log_message(self, *args):  # noqa: A003
                pass

        self.handler_class = Handler

    def start(self):
        """Bind the loopback listener and serve on it.

        The listener is opened here and not in the constructor, so a
        bridge that is never started owns no socket.
        """
        self.server = http.server.ThreadingHTTPServer(
            ("127.0.0.1", self.port), self.handler_class)
        self.thread = threading.Thread(target=self.server.serve_forever,
                                       daemon=True)
        self.thread.start()
        return self

    def stop(self) -> None:
        if self.server is None:
            return
        self.server.shutdown()
        self.server.server_close()
        self.server = None

    def answer(self, handler, status, headers, body, error=None) -> None:
        """Write one answer back to the caller."""
        payload = body or b""
        handler.send_response(status)
        for name, value in (headers or []):
            handler.send_header(name, value)
        if error:
            handler.send_header(BRIDGE_ERROR_HEADER, error)
        handler.send_header("Content-Length", str(len(payload)))
        handler.end_headers()
        if payload:
            handler.wfile.write(payload)

    def handle(self, handler) -> None:
        """One request: the health path, or a forwarded request."""
        if handler.path == BRIDGE_HEALTH_PATH:
            self.answer(handler, 200, [("Content-Type", "application/json")],
                        b'{"status":"ok"}')
            return
        length = int(handler.headers.get("Content-Length") or 0)
        body = handler.rfile.read(length) if length else b""
        headers = {name: value for name, value in handler.headers.items()}
        if bearer_of(headers.get("Authorization")) != self.token:
            # Not the Rails credential: this request does not belong to
            # the Rails tier, and it is refused rather than forwarded.
            self.refused += 1
            self.answer(handler, 403,
                        [("Content-Type", "application/json")],
                        b'{"error":"forbidden"}', "credential-mismatch")
            return
        self.requests += 1
        try:
            status, answer_headers, answer = self.forwarder.forward(
                handler.command, handler.path, headers, body)
        except Exception as error:  # noqa: BLE001 - the kind is the report
            self.last_error = type(error).__name__
            self.answer(handler, 502,
                        [("Content-Type", "application/json")],
                        b'{"error":"upstream-unreachable"}',
                        "upstream-" + type(error).__name__)
            return
        self.answer(handler, status, answer_headers, answer)


class BridgeProcess:
    """The bridge as a child process of the driver.

    The bridge is its own process so that its CPU and its memory are its
    own and can be sampled as a named part of the measured stack. The
    endpoint and the credential reach it through its environment, so
    neither sits in its command line.
    """

    def __init__(self, upstream: str, token: str, port: int, probe_path: Path,
                 timeout: float = 10.0):
        self.upstream = upstream
        self.token = token
        self.port = port
        self.probe_path = probe_path
        self.timeout = timeout
        self.process = None

    def start(self) -> tuple[bool, str]:
        """Start the bridge; (ok, reason). The reason names no value."""
        environment = dict(os.environ)
        environment[BRIDGE_UPSTREAM_ENV] = self.upstream
        environment[BRIDGE_TOKEN_ENV] = self.token
        self.process = subprocess.Popen(
            [sys.executable, str(Path(__file__).resolve()), "tls-bridge",
             "--port", str(self.port), "--probe-out", str(self.probe_path),
             "--timeout", str(self.timeout)],
            env=environment, stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL)
        deadline = time.monotonic() + 30.0
        while time.monotonic() < deadline:
            if self.probe_path.exists():
                probe = self.probe()
                if not probe.get("reachable"):
                    self.stop()
                    return False, ("the runner-local bridge could not reach "
                                   "the approved endpoint (%s)"
                                   % self.kind(probe))
                break
            if self.process.poll() is not None:
                return False, ("the runner-local bridge did not start (%s)"
                               % self.kind(self.probe()))
            time.sleep(0.1)
        else:
            self.stop()
            return False, ("the runner-local bridge did not report its probe "
                           "in time")
        health = "http://127.0.0.1:%d%s" % (self.port, BRIDGE_HEALTH_PATH)
        if not wait_for_url(health, 10.0):
            self.stop()
            return False, "the runner-local bridge did not answer its health probe"
        return True, ""

    def probe(self) -> dict:
        """The bridge's own verdict about the approved endpoint."""
        try:
            probe = json.loads(self.probe_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return probe if isinstance(probe, dict) else {}

    def kind(self, probe: dict) -> str:
        """The categorical name of a failure: never a value."""
        kind = str(probe.get("kind") or "unknown")
        return kind if re.fullmatch(r"[A-Za-z_]{1,40}", kind) else "unknown"

    def pid(self):
        return self.process.pid if self.process else None

    def stop(self) -> None:
        if self.process is None:
            return
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
        self.process = None


def cmd_tls_bridge(args, opener=None) -> int:
    """Run the loopback bridge in front of the approved endpoint.

    The endpoint and the one credential the bridge accepts come from the
    environment, never from the command line.

    The bridge probes the approved endpoint before it serves anything: a
    bridge that cannot reach the endpoint has to say so before the
    measurement starts, not halfway through it. The probe's verdict is
    written as JSON for the driver to read, and the failure's name is
    categorical, so neither an endpoint nor a credential travels with
    it.
    """
    upstream = (os.environ.get(BRIDGE_UPSTREAM_ENV) or "").strip()
    token = (os.environ.get(BRIDGE_TOKEN_ENV) or "").strip()
    probe = {"reachable": False, "kind": "not-configured"}
    if upstream and token:
        forwarder = HttpsForwarder(upstream, timeout=args.timeout)
        try:
            forwarder.forward("GET", LISTING_PATH,
                              {"Authorization": "Bearer %s" % token}, b"")
            probe = {"reachable": True, "kind": "answered"}
        except Exception as error:  # noqa: BLE001 - the kind is the report
            probe = {"reachable": False, "kind": type(error).__name__}
    if args.probe_out:
        path = Path(args.probe_out)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(probe, indent=2) + "\n", encoding="utf-8")
    if not probe["reachable"]:
        print("the runner-local bridge could not reach the approved endpoint "
              "(%s)" % probe["kind"], file=sys.stderr)
        return 3
    bridge = TlsBridge(upstream, token, args.port, timeout=args.timeout)
    bridge.start()
    try:
        while True:
            time.sleep(0.5)
    except KeyboardInterrupt:
        pass
    finally:
        bridge.stop()
    return 0


class Edge:
    """The shipped front edge, rendered for this run and driven by nginx.

    The same shape as the edge `star_edge_check.py` drives: the shipped
    configuration, the real nginx binary, and a reload between the
    tiers. This driver owns the configuration it renders, so the reload
    is a reload of this run's own file.
    """

    def __init__(self, nginx: str, prefix: Path, conf: Path, port: int):
        """Start the rendered configuration and wait for the edge to answer.

        The nginx binary is the real one and the configuration is the
        shipped file with this run's addresses, so what answers here is
        what staging runs. A refusal or a silent edge is an error, not
        an empty measurement.
        """
        self.nginx = nginx
        self.prefix = prefix
        self.conf = conf
        self.port = port
        self.url = "http://127.0.0.1:%d" % port
        started = subprocess.run([nginx, "-c", str(conf), "-p", str(prefix)],
                                 capture_output=True, text=True)
        if started.returncode != 0:
            raise CompareRefusal(
                "nginx refused the rendered configuration: %s"
                % (started.stderr.strip() or started.stdout.strip()))
        if not wait_for_url(self.url + "/health", 30.0):
            log = prefix / "error.log"
            detail = (log.read_text(encoding="utf-8") if log.exists()
                      else "no error log")
            raise CompareRefusal("the front edge did not start: %s" % detail)

    def reload(self) -> None:
        """Reload the edge with the allowlist as it is on disk now."""
        subprocess.run([self.nginx, "-c", str(self.conf), "-p", str(self.prefix),
                        "-s", "reload"], check=True)

    def master_pid(self) -> int | None:
        """The pid of the nginx master, from the pid file this run rendered."""
        try:
            return int((self.prefix / "nginx.pid").read_text(
                encoding="utf-8").strip())
        except (OSError, ValueError):
            return None

    def stop(self) -> None:
        """Stop the edge; a leaked listener would make the next run lie."""
        subprocess.run([self.nginx, "-c", str(self.conf), "-p", str(self.prefix),
                        "-s", "quit"], check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


# --------------------------------------------------------------------------- #
# self-test: prove the measurement core without the port
# --------------------------------------------------------------------------- #

class StubUpstream:
    """A mock `star-http`: 200 + a course array, or a failure mode.

    The benchmark's correctness filter, backend attribution and error
    bucketing are all exercised by switching what this serves.
    """

    def __init__(self, mode: str, port: int):
        import http.server
        self.mode = mode
        self.port = port
        self.requests = 0
        upstream = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_GET(self):  # noqa: N802 - the http.server API
                upstream.requests += 1
                body = json.dumps([{"id": 1, "name": "Parity Course"}]).encode()
                if upstream.mode == "fail":
                    self.send_response(500)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                if upstream.mode in ("rust", "canvas"):
                    self.send_header(BACKEND_HEADER, upstream.mode)
                if upstream.mode == "parse":
                    body = b"not json at all"
                elif upstream.mode == "shape":
                    body = json.dumps({"error": "not a listing"}).encode()
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):  # noqa: A003
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def start(self):
        self.thread.start()
        return self

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


def cmd_self_test(args, opener=None) -> int:
    """Prove the measurement core against stub upstreams.

    Each mode of the stub upstream breaks exactly one rule the benchmark
    polices; the assertions check the counters and that only correct
    responses reach the latency numbers.
    """
    checks = []

    def check(name, condition, detail=""):
        checks.append((name, bool(condition), detail))
        print("%-46s %s %s" % (name, "OK" if condition else "FAIL", detail))

    # percentile math, pinned to the nearest-rank definition
    check("p50 of [1,2,3,4] is 2", percentile([1, 2, 3, 4], 0.50) == 2)
    check("p95 of 1..100 is 95", percentile(list(range(1, 101)), 0.95) == 95)
    check("p99 of 1..1000 is 990", percentile(list(range(1, 1001)), 0.99) == 990)

    # classification: every failure mode lands in its own bucket
    ok_body = json.dumps([{"id": 1, "name": "x"}])
    correct, kind = classify(200, {}, ok_body, None)
    check("200 + array shape is correct", correct and kind is None)
    correct, kind = classify(200, {BACKEND_HEADER: "rust"}, ok_body, "rust")
    check("intended backend answers correctly", correct)
    correct, kind = classify(200, {BACKEND_HEADER: "canvas"}, ok_body, "rust")
    check("wrong backend is not correct", not correct
          and kind == "wrong-backend(canvas)")
    correct, kind = classify(500, {}, "", None)
    check("500 is a status error", not correct and kind == "status=500")
    correct, kind = classify(200, {}, "not json", None)
    check("unparseable body is a parse error", not correct and kind == "parse")
    correct, kind = classify(200, {}, json.dumps({"errors": []}), None)
    check("non-array body is a shape error", not correct and kind == "shape")

    # end-to-end against the stub upstream: correct counting and
    # percentiles, and that a failing upstream never yields latency numbers
    for mode, expected_backend, expect_correct in (
        ("rust", "rust", True),
        ("canvas", "canvas", True),
        ("canvas", "rust", False),
        ("fail", None, False),
        ("parse", None, False),
        ("shape", None, False),
    ):
        stub = StubUpstream(mode, free_port()).start()
        try:
            bench = Bench("http://127.0.0.1:%d" % stub.port, "token",
                          expected_backend, concurrency=2, warmup=2,
                          duration=0.5, timeout=5.0, server_pids=None,
                          database_url=None)
            bench.warm_up()
            result = bench.one_repeat("selftest-%s" % mode, 1, None, lambda *_: None)
            latency = result["latency_ms_correct"]
            if expect_correct:
                check("stub %s: correct responses counted" % mode,
                      result["correct"] > 0 and latency["n"] == result["correct"],
                      "correct=%d n=%d" % (result["correct"], latency["n"]))
                check("stub %s: percentiles ordered" % mode,
                      latency["p50"] <= latency["p95"] <= latency["p99"] <= latency["max"])
                check("stub %s: backend attributed" % mode,
                      result["backend_counts"].get(mode, 0) == result["sent"],
                      str(result["backend_counts"]))
            else:
                expected_bucket = {
                    "fail": "status_err", "parse": "parse_err",
                    "shape": "shape_err",
                }.get(mode, "wrong_backend")
                check("stub %s: nothing counted correct" % mode,
                      result["correct"] == 0 and latency["n"] == 0,
                      "buckets=%s" % {k: v for k, v in result.items()
                                      if k.endswith("_err") or k == "wrong_backend"})
                check("stub %s: error bucketed as %s" % (mode, expected_bucket),
                      result.get(expected_bucket, 0) == result["sent"])
        finally:
            stub.stop()

    failed = [name for name, ok, _ in checks if not ok]
    print("\nself-test: %d checks, %d failed" % (len(checks), len(failed)))
    if failed:
        for name in failed:
            print("  FAILED: %s" % name)
        return 1
    return 0


# --------------------------------------------------------------------------- #

# The columns of the per-directory CSV: the combined evidence table.
# The PostgreSQL detail is here too, not only in the JSON summary: the
# load the database carried is part of the evidence table, and a cell
# that could not be measured is left empty rather than filled with a
# zero.
SUMMARY_CSV_COLUMNS = ["label", "repeats", "sent", "correct", "wrong_backend",
                       "status_err", "parse_err", "shape_err", "exc",
                       "correct_rps_mean", "p50_ms", "p95_ms", "p99_ms", "max_ms",
                       "server_cpu_s_total", "cpu_s_per_1k_correct",
                       "server_peak_rss_mb", "pg_available",
                       "pg_numbackends_max", "pg_xact_commit_per_s",
                       "pg_xact_rollback_per_s", "pg_tup_returned_per_s"]


def write_summary_csv(csv_path: Path, summary: dict) -> None:
    """Append one row to the per-directory evidence table.

    A metric that could not be measured is written as an empty cell, the
    CSV's own null: an empty cell says "not measured", a zero would say
    "measured, and it was nothing".
    """
    new_file = not csv_path.exists()
    row = dict(summary)
    row.update(pg_summary_columns(summary))
    with csv_path.open("a", encoding="utf-8") as handle:
        if new_file:
            handle.write(",".join(SUMMARY_CSV_COLUMNS) + "\n")
        handle.write(",".join(
            "" if row.get(column) is None else str(row.get(column))
            for column in SUMMARY_CSV_COLUMNS) + "\n")


def pg_summary_columns(summary: dict) -> dict:
    """The PostgreSQL load numbers of a summary, as CSV cells.

    The numbers come from the repeat whose sample was the longest, so
    the table carries the busiest repeat of the run rather than an
    average that could hide a spike. A number that was not measured is
    absent, never zero.
    """
    samples = [sample for sample in (summary.get("pg") or [])
               if isinstance(sample, dict) and sample.get("available")]
    if not samples:
        return {column: None for column in
                ("pg_numbackends_max", "pg_xact_commit_per_s",
                 "pg_xact_rollback_per_s", "pg_tup_returned_per_s")}
    busiest = max(samples, key=lambda sample: sample.get("samples", 0))
    return {
        "pg_numbackends_max": busiest.get("numbackends_max"),
        "pg_xact_commit_per_s": busiest.get("xact_commit_per_s"),
        "pg_xact_rollback_per_s": busiest.get("xact_rollback_per_s"),
        "pg_tup_returned_per_s": busiest.get("tup_returned_per_s"),
    }


def cmd_bench(args, opener=None) -> int:
    """Benchmark one configuration and write raw + summary artifacts."""
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    if args.server_pid:
        server_pid = int(args.server_pid)
    else:
        server_pid = None
    bench = Bench(args.url, args.token, args.expected_backend,
                  args.concurrency, args.warmup, args.duration,
                  args.timeout, server_pid, args.database_url,
                  opener=opener)
    warm_ok = bench.warm_up()
    print("warm-up: %d/%d ok" % (warm_ok, args.warmup))
    runs = [bench.one_repeat(args.label, repeat, out_dir, print)
            for repeat in range(1, args.repeats + 1)]
    summary = summarize(runs)
    summary["note"] = args.note
    summary["commands"] = [
        "python3 tools/parity/perf_bench.py bench --url %s --token $STAR_REPLAY_TOKEN"
        " --label %s --out-dir %s --concurrency %d --warmup %d --duration %s"
        " --repeats %d%s" % (
            args.url, args.label, args.out_dir, args.concurrency, args.warmup,
            args.duration, args.repeats,
            " --expected-backend %s" % args.expected_backend
            if args.expected_backend else "")
    ]
    (out_dir / ("%s.json" % args.label)).write_text(
        json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    # append to a per-directory CSV for the combined evidence table
    write_summary_csv(out_dir / "summary.csv", summary)
    print(json.dumps(summary, indent=2))
    return 0 if summary["correct"] > 0 and summary["wrong_backend"] == 0 else 3


def cmd_staging_safe(args, opener=None) -> int:
    """Benchmark a protected staging endpoint without disclosing it.

    The endpoint and the credential come from the environment; the target
    has to name the one hostname the owner approved; a redirect is never
    followed; the summary records a placeholder instead of the URL and the
    JSONL records a safe label instead of the served backend's raw value;
    and every published string is scrubbed of the protected values. The
    run is refused when a measured request was not correct or was served
    by the wrong backend.

    No database is contacted in this lane: the PostgreSQL load numbers
    are reported unavailable rather than sampled, because the database
    URL would be an arbitrary address this lane has no approval for.
    """
    try:
        target, token, approved = staging_safe_inputs(args.expected_backend)
    except StagingSafeRefusal as refusal:
        print("staging-safe benchmark refused: %s" % refusal, file=sys.stderr)
        return 4
    if not SAFE_LABEL.match(args.label):
        print("staging-safe benchmark refused: --label must be one simple "
              "label (letters, digits, '.', '_', ':' or '-')",
              file=sys.stderr)
        return 4
    secrets = [target, token]
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    bench = Bench(target, token, args.expected_backend,
                  args.concurrency, args.warmup, args.duration,
                  args.timeout, args.server_pid, None,
                  opener=opener if opener is not None else strict_opener(),
                  safe=True)
    warm = {"sent": 0, "ok": 0, "correct": 0, "wrong_backend": 0}
    try:
        warm = bench.warm_up_counts()
        print("warm-up: %d/%d answered 200" % (warm["ok"], args.warmup))
        runs = [bench.one_repeat(args.label, repeat, out_dir, print)
                for repeat in range(1, args.repeats + 1)]
    except Exception as error:  # noqa: BLE001 - reported, never raised
        # Only the kind of failure is reported: an exception's own message
        # can carry the endpoint it was about.
        print("staging-safe benchmark failed: %s" % type(error).__name__,
              file=sys.stderr)
        return 3
    summary = summarize(runs)
    summary["mode"] = "staging-safe"
    summary["url"] = REDACTED
    summary["warmup"] = warm
    summary["note"] = args.note
    # The load numbers are absent, not invented: this lane contacts no
    # database, so there is nothing to sample.
    summary["pg_available"] = False
    summary["pg"] = {"available": False, "samples": 0,
                     "reason": "staging-safe mode contacts no database"}
    # The recorded command names the environment, never the endpoint or
    # the credential.
    summary["commands"] = [
        "python3 tools/parity/perf_bench.py staging-safe --expected-backend %s"
        " --label %s --out-dir %s --concurrency %d --warmup %d --duration %s"
        " --repeats %d" % (
            args.expected_backend, args.label, args.out_dir, args.concurrency,
            args.warmup, args.duration, args.repeats),
        "the target and the credential come from the environment (%s, %s);"
        " the target has to name the owner-approved host in %s" % (
            STAR_PERF_TARGET_URL_ENV, STAR_PERF_TOKEN_ENV,
            STAR_PERF_APPROVED_HOST_ENV),
    ]
    summary["failures"] = staging_safe_failures(summary)
    payload = scrub_structure(summary, secrets)
    (out_dir / ("%s.json" % args.label)).write_text(
        json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    write_summary_csv(out_dir / "summary.csv", payload)
    print(json.dumps(payload, indent=2))
    if payload["failures"]:
        print("staging-safe benchmark refused: %s"
              % "; ".join(payload["failures"]), file=sys.stderr)
        return 3
    return 0


def measure_compare_tier(edge, tier, expected_backend, allowlist, args,
                         out_dir, opener, rails_pids, rust_pids,
                         upstream_url, token, unusable_reason=None,
                         bridge_pid=None, database_url=None) -> dict:
    """Measure one tier of the comparison and judge it.

    The tier's allowlist is written and the edge reloaded, and the edge
    is asked which backend it answers with before anything is timed:
    nginx reloads asynchronously, so timing a tier before the edge has
    switched would measure the other backend under this tier's name.

    `token` is the tier's own credential. The two tiers carry separate
    ones: the Rails tier carries the Rails credential and the Rust tier
    carries the candidate's own, so neither stack ever receives the
    other's bearer token.

    The tier's own processes are sampled across the whole window, so the
    CPU and the memory of both tiers are measured the same way. A tier
    that runs in a container is several processes and all of them are
    counted: the CPU is the sum of what they spent and the memory is the
    peak of what they held.

    The processes in front of the user are sampled too, so the combined
    footprint of the edge with both stacks up can be published next to
    the tier's own numbers. The worker set is read after the reload,
    because a reload forks new workers and retires the old ones.

    A tier that could not be run at all is reported as unavailable with
    the reason; it is never reported as a tier with no numbers. An
    upstream the shipped edge cannot proxy is such a reason: the tier
    is not attempted, because the edge would answer with its own error
    rather than with the tier's backend.
    """
    rails_pids = as_pid_list(rails_pids)
    rust_pids = as_pid_list(rust_pids)
    tier_pids = rails_pids if tier == "canvas" else rust_pids
    allowlist.write_text(tier_allowlist(tier), encoding="utf-8")
    edge.reload()
    if unusable_reason:
        return {
            "tier": tier,
            "expected_backend": expected_backend,
            "measured": False,
            "status": "unavailable",
            "failures": [unusable_reason],
        }
    if upstream_url:
        reachable, kind = upstream_reachable(upstream_url, args.timeout, opener)
        if not reachable:
            return {
                "tier": tier,
                "expected_backend": expected_backend,
                "measured": False,
                "status": "unavailable",
                "failures": ["the %s upstream did not answer (%s)"
                             % (tier, kind)],
            }
    if not wait_for_backend(edge.url, expected_backend, args.timeout, opener):
        return {
            "tier": tier,
            "expected_backend": expected_backend,
            "measured": False,
            "status": "unavailable",
            "failures": ["the edge did not answer with the %s backend after "
                         "the reload" % expected_backend],
        }
    master = edge.master_pid()
    workers = child_pids(master) if master else []
    pids = ([master] if master else []) + workers
    pids.extend(rails_pids)
    pids.extend(rust_pids)
    if bridge_pid:
        pids.append(bridge_pid)
    components = {
        "nginx_master": {
            "measured": bool(master),
            "pids": [master] if master else [],
            "reason": None if master else "the edge's master pid is unknown",
        },
        "nginx_workers": {
            "measured": bool(workers),
            "pids": workers,
            "reason": None if workers else "no worker of the edge was found",
        },
        "rails": {
            "measured": bool(rails_pids),
            "pids": rails_pids,
            "reason": None if rails_pids else
            "the Rails instance is not a process on this host, so its "
            "memory and CPU are not in this total",
        },
        "rust": {
            "measured": bool(rust_pids),
            "pids": rust_pids,
            "reason": None if rust_pids else
            "the star-http process was not named, so its memory and CPU "
            "are not in this total",
        },
    }
    if bridge_pid:
        # The bridge in front of the approved endpoint is a process of
        # this run and a part of the measured path, so it is named here
        # and counted in the total.
        components["tls_bridge"] = {
            "measured": True,
            "pids": [bridge_pid],
            "reason": None,
        }
    sampler = ProcessSetSampler(pids)
    sampler.start()
    try:
        bench = Bench(edge.url, token, expected_backend,
                      args.concurrency, args.warmup, args.duration,
                      args.timeout, tier_pids,
                      database_url, opener=opener)
        warm_ok = bench.warm_up()
        print("warm-up: %d/%d ok" % (warm_ok, args.warmup))
        runs = [bench.one_repeat("compare__%s" % tier, repeat, out_dir, print)
                for repeat in range(1, args.repeats + 1)]
    finally:
        sample = sampler.stop()
    summary = summarize(runs)
    summary["tier"] = tier
    summary["measured"] = True
    summary["process_sample"] = sample
    summary["components"] = components
    verdict = tier_verdict(summary)
    summary["status"] = verdict["status"]
    summary["failures"] = verdict["failures"]
    return summary


def run_comparison(args, opener, secrets, *, rails_upstream, rails_address,
                   rails_reason, rails_probe, rust_address, rails_token,
                   rust_token, credentials, commands, bridge_pid=None,
                   parity=None, rails_pids=None, rust_pids=None,
                   rails_via_bridge=False, rails_database_url=None) -> int:
    """Measure the two tiers of one listing through one front edge.

    The shared core of both lanes. The shipped edge is rendered with
    this run's addresses, started, and then the same listing is measured
    twice through it: once with the shipped allowlist (the listing goes
    to Rails) and once with the pilot pair enabled (the listing goes to
    star-http). Both tiers get the identical request mix at the
    identical budget against the identical edge URL, and the edge is
    reloaded between them.

    The two tiers carry separate credentials: `rails_token` for the tier
    the edge routes to Rails and `rust_token` for the tier it routes to
    star-http. Neither stack ever receives the other's bearer token.

    A tier is only a tier when every answer it measured carried the
    backend it was meant to exercise: an unattributable answer makes the
    tier unavailable and an answer from the other backend makes it fail.

    A comparison needs more than two usable tiers. It needs the two
    tiers to have been measured over paths of the same shape, and it
    needs a live parity verdict that says both tiers answer the same
    recorded case. When either is missing the run says what is missing
    and publishes no comparison: the difference between two numbers
    taken over two different paths is a fact about the paths, and
    publishing it as a comparison would turn the path into the claim.

    The Rails endpoint is redacted the way the staging-safe lane redacts
    its target, and no bearer token is ever published: the payload is
    scrubbed of them and then checked for them before it is written, and
    a payload that still carries one is not written at all.

    This measures two stacks behind one edge. It does not say the two
    answer the same thing -- that is the parity gate's verdict, and the
    protected lane refuses to measure without it.
    """
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    if rails_address and rust_address and rails_address == rust_address:
        # Two tiers with one address are one backend: the edge would route
        # both of them to it, and the comparison would measure one
        # application twice. The shipped configuration names the
        # candidate's own address, so a Rails tier on that same address is
        # refused here rather than measured.
        print("compare refused: both tiers name the same backend address; "
              "the two tiers would answer from one backend", file=sys.stderr)
        return 4

    try:
        shipped_map = SHIPPED_MAP.read_text(encoding="utf-8")
    except OSError:
        print("compare refused: the shipped allowlist is not readable",
              file=sys.stderr)
        return 4
    entries = active_map_entries(shipped_map)
    if entries:
        print("compare refused: the shipped allowlist now enables %s; the "
              "Rails tier would no longer be the Rails tier" % entries,
              file=sys.stderr)
        return 4

    prefix = Path(tempfile.mkdtemp(prefix="star-edge-compare."))
    edge_port = free_port()
    replacements = edge_replacements(prefix, edge_port, rails_address,
                                     rust_address)
    try:
        conf_text = render_edge_conf(SHIPPED_CONF.read_text(encoding="utf-8"),
                                     replacements)
    except CompareRefusal as refusal:
        print("compare refused: %s" % refusal, file=sys.stderr)
        return 4
    except OSError:
        print("compare refused: the shipped edge configuration is not "
              "readable", file=sys.stderr)
        return 4
    conf = prefix / "nginx.conf"
    conf.write_text(conf_text, encoding="utf-8")
    allowlist = prefix / "enabled.map"
    allowlist.write_text(shipped_map, encoding="utf-8")

    try:
        edge = Edge(args.nginx, prefix, conf, edge_port)
    except CompareRefusal as refusal:
        print("compare unavailable: %s" % refusal, file=sys.stderr)
        return 5
    except OSError:
        print("compare unavailable: the nginx binary was not usable at %s"
              % args.nginx, file=sys.stderr)
        return 5

    try:
        results = {}
        for tier, expected_backend in COMPARE_TIERS:
            if tier == "canvas":
                upstream_url, unusable, token = rails_probe, rails_reason, rails_token
            else:
                upstream_url, unusable, token = (args.rust_upstream, None,
                                                 rust_token)
            results[tier] = measure_compare_tier(
                edge, tier, expected_backend, allowlist, args, out_dir,
                opener, rails_pids, rust_pids, upstream_url, token,
                unusable, bridge_pid,
                rails_database_url if tier == "canvas" else args.database_url)
    finally:
        edge.stop()

    canvas = results.get("canvas", {})
    rust = results.get("rust", {})
    statuses = {tier: result.get("status") for tier, result in results.items()}
    failures = ["%s tier: %s" % (tier, reason)
                for tier, result in results.items()
                for reason in result.get("failures", [])]

    # The path each tier was measured over, and whether the two are the
    # same shape. The description names the class of every hop and never
    # the address, so the protected lane's endpoint does not travel with
    # the report.
    canvas_path = tier_network_path(rails_upstream or "", rails_via_bridge)
    rust_path = tier_network_path(args.rust_upstream or "")
    equivalent_paths = paths_equivalent(canvas_path, rust_path)
    parity_result = (parity or {}).get("result")
    parity_proved = parity_result == "equivalent"

    not_comparable = []
    if not equivalent_paths:
        not_comparable.append(
            "the two tiers were measured over network paths of different "
            "shapes, so the difference between their numbers is a fact "
            "about the paths and not about the applications")
    if not parity_proved:
        not_comparable.append(
            "no live parity verdict proved that the two tiers answer the "
            "same recorded case, so the two tiers' data is not proven to "
            "be the same data")

    if "failed" in statuses.values():
        verdict = "failed"
    elif "unavailable" in statuses.values():
        verdict = "incomplete"
    elif not_comparable:
        verdict = "not-comparable"
    else:
        verdict = "complete"

    if verdict == "complete":
        delta = compare_delta(canvas, rust)
        delta["status"] = "complete"
    elif verdict == "not-comparable":
        delta = {"status": "not-comparable", "definition": "rust - canvas",
                 "metrics": {},
                 "reason": "; ".join(not_comparable)}
    else:
        unusable = ["%s (%s)" % (tier, status)
                    for tier, status in statuses.items() if status != "ok"]
        delta = {"status": "unavailable", "definition": "rust - canvas",
                 "metrics": {},
                 "reason": "a comparison needs both tiers to be usable; "
                           "unusable: %s" % ", ".join(unusable)}
    combined = combined_footprint(rust.get("process_sample") or {},
                                   "rust-tier", rust.get("correct", 0),
                                   rust.get("components") or {})

    fairness = {
        "request_mix": {
            "identical_for_both_tiers": True,
            "path": LISTING_PATH,
            "method": "GET",
            "note": "both tiers answer the same request against the same "
                    "edge URL",
        },
        "budget": {
            "identical_for_both_tiers": True,
            "concurrency": args.concurrency,
            "warmup_requests": args.warmup,
            "duration_budget_s": args.duration,
            "repeats": args.repeats,
        },
        "data": {
            "identical_for_both_tiers": parity_proved,
            "seed_source": "migration/tools/parity/replay-seed.json",
            "evidence": ("a live parity verdict compared both live backends "
                         "against the recorded case"
                         if parity_proved else
                         "no live parity verdict compared the two live "
                         "backends against the recorded case"),
            "parity": parity,
        },
        "network_path": {
            "rule": PATH_EQUIVALENCE_RULE,
            "equivalent": equivalent_paths,
            "client_to_edge": {
                "host_class": PATH_LOOPBACK,
                "note": "the benchmark reaches the edge on the runner's "
                        "loopback, for both tiers",
            },
            "tiers": {"canvas": canvas_path, "rust": rust_path},
            "reason": None if equivalent_paths else
            "the two tiers' paths are not the same shape",
        },
    }

    payload = {
        "mode": "compare",
        "edge_url": edge.url,
        # The Rails endpoint is the protected one; the candidate's own
        # address is published, because it is the thing under test.
        "rails_upstream": REDACTED if rails_upstream else None,
        "rails_upstream_reason": rails_reason,
        "rust_upstream": args.rust_upstream,
        # Which credential each tier carried, and whether they were
        # separate. The values themselves are never published.
        "credentials": credentials,
        # The live parity verdict the measurement was taken under.
        "parity": parity,
        # Whether the two tiers were measured the same way: the same
        # request mix, the same data, the same concurrency and the same
        # network path. A comparison is published only when all of it
        # holds.
        "fairness": fairness,
        "concurrency": args.concurrency,
        "warmup_requests": args.warmup,
        "duration_budget_s": args.duration,
        "repeats": args.repeats,
        "tiers": results,
        "delta": delta,
        "combined": combined,
        "verdict": verdict,
        # A comparison is published only when both tiers were measured
        # and usable and the two were measured the same way. Anything
        # else is an incomplete run, and the run's exit code says so.
        "comparison_published": verdict == "complete",
        "not_comparable_reasons": not_comparable,
        "failures": failures,
        "note": args.note,
        "commands": commands,
    }
    published = scrub_protected_values(payload, secrets)
    leaks = find_leaks(published, secrets)
    if leaks:
        print("compare refused: the published payload still carried %d "
              "protected value(s)" % len(leaks), file=sys.stderr)
        return 4

    (out_dir / "compare.json").write_text(
        json.dumps(published, indent=2) + "\n", encoding="utf-8")
    for tier, result in results.items():
        tier_payload = scrub_protected_values(result, secrets)
        (out_dir / ("compare__%s.json" % tier)).write_text(
            json.dumps(tier_payload, indent=2) + "\n", encoding="utf-8")
        if result.get("measured"):
            write_summary_csv(out_dir / "summary.csv", tier_payload)
    if rust.get("measured"):
        write_summary_csv(out_dir / "summary.csv", {
            "label": combined["label"],
            "repeats": rust.get("repeats"),
            "sent": rust.get("sent"),
            "correct": rust.get("correct"),
            "wrong_backend": rust.get("wrong_backend"),
            "status_err": rust.get("status_err"),
            "parse_err": rust.get("parse_err"),
            "shape_err": rust.get("shape_err"),
            "exc": rust.get("exc"),
            "correct_rps_mean": rust.get("correct_rps_mean"),
            "p50_ms": rust.get("p50_ms"),
            "p95_ms": rust.get("p95_ms"),
            "p99_ms": rust.get("p99_ms"),
            "max_ms": rust.get("max_ms"),
            "server_cpu_s_total": combined.get("cpu_s_total"),
            "cpu_s_per_1k_correct": combined.get("cpu_s_per_1k_correct"),
            "server_peak_rss_mb": combined.get("peak_rss_mb_total"),
            "pg_available": rust.get("pg_available"),
            "pg": rust.get("pg"),
        })

    print(json.dumps(published, indent=2))
    if failures:
        print("compare %s: %s" % (verdict, "; ".join(failures)),
              file=sys.stderr)
    if verdict == "failed":
        return 3
    if verdict == "incomplete":
        return 5
    if verdict == "not-comparable":
        print("compare published no comparison: %s" % "; ".join(not_comparable),
              file=sys.stderr)
        return 6
    return 0


def token_from_file(path: str | None) -> tuple[str | None, str | None]:
    """The credential in a file, or the reason the file could not be read.

    A tier that runs in a container mints its own credential inside that
    container, so the credential reaches the runner as a file rather than
    as an argument. The value is never printed.
    """
    if not path:
        return None, None
    try:
        text = Path(path).read_text(encoding="utf-8")
    except OSError as error:
        return None, ("the credential file %s could not be read (%s)"
                      % (Path(path).name, type(error).__name__))
    value = text.strip()
    if not value:
        return None, ("the credential file %s is empty"
                      % Path(path).name)
    return value, None


def rails_process_set(rails_pid, rails_container_pid,
                      proc_root: Path = Path("/proc")) -> list[int]:
    """The processes that make up the Rails tier on this host.

    A Rails tier that runs in a container is the container's processes:
    the container's init process and everything below it. The CPU and the
    memory of the tier are the CPU and the memory of that whole set, and
    the set is what makes the Rails tier's numbers comparable with the
    candidate's.
    """
    pids: list[int] = []
    if rails_container_pid:
        pids.append(rails_container_pid)
        pids.extend(descendant_pids(rails_container_pid, proc_root))
    if rails_pid:
        pids.append(rails_pid)
    return as_pid_list(pids)


def cmd_compare(args, opener=None) -> int:
    """Measure the Rails tier and the Rust tier of one listing through one edge.

    The local lane. Its endpoint and its credential are command-line
    arguments, so it is for an instance the run owns -- a local Rails, a
    stub -- and not for the owner's protected one. The protected lane is
    `compare-protected`.

    The driver renders the shipped front edge with its own addresses,
    starts it, and then measures the same listing twice through it: once
    with the shipped allowlist (the listing goes to Rails) and once with
    the pilot pair enabled (the listing goes to star-http). Both tiers
    get the identical request mix at the identical budget against the
    identical edge URL, and the edge is reloaded between them.

    Each tier can carry its own credential: `--rails-token-file` and
    `--rust-token-file` name files, and a tier that runs in a container
    mints its credential inside that container. Two different tiers with
    one credential between them would hand one stack the other's bearer
    token, so two named credentials that hold the same value are refused.

    A tier is only a tier when every answer it measured carried the
    backend it was meant to exercise: an unattributable answer makes the
    tier unavailable and an answer from the other backend makes it fail.

    A comparison needs both tiers AND the two of them measured the same
    way: over network paths of the same shape and against data proven to
    be the same data by a live parity verdict. `--parity-report` names
    that verdict. When a condition is missing the run publishes no
    comparison and exits non-zero, so the job that ran it cannot stay
    green over it.

    The Rails endpoint is redacted the way the staging-safe lane
    redacts its target, and the bearer token is never published: the
    payload is scrubbed of both and then checked for both before it is
    written, and a payload that still carries one is not written at all.
    """
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    token = args.token or ""
    rails_token, rails_token_reason = token_from_file(args.rails_token_file)
    if rails_token_reason:
        print("compare refused: %s" % rails_token_reason, file=sys.stderr)
        return 4
    rust_token, rust_token_reason = token_from_file(args.rust_token_file)
    if rust_token_reason:
        print("compare refused: %s" % rust_token_reason, file=sys.stderr)
        return 4
    separate = bool(rails_token or rust_token)
    rails_token = rails_token or token
    rust_token = rust_token or token
    if not rails_token or not rust_token:
        print("compare refused: no bearer token was supplied", file=sys.stderr)
        return 4
    for name, value in (("Rails", rails_token), ("Rust", rust_token)):
        if any(character.isspace() for character in value):
            print("compare refused: the %s bearer token must be one token "
                  "without whitespace" % name, file=sys.stderr)
            return 4
    if separate and rails_token == rust_token:
        print("compare refused: the two tiers were given the same bearer "
              "token; one stack would receive the other's credential",
              file=sys.stderr)
        return 4
    send = opener if opener is not None else strict_opener()
    # The local lane's Rails tier is one the run owns, on the runner's own
    # loopback. Its bare host is the host of every other address in the
    # run as well, so it is the URL and the host:port that are scrubbed
    # and not the host alone.
    secrets = protected_values([rails_token, rust_token],
                               [args.rails_upstream], include_host=False)

    try:
        rust_address = upstream_address(args.rust_upstream)
    except CompareRefusal as refusal:
        print("compare refused: %s" % refusal, file=sys.stderr)
        return 4

    rails_address = None
    rails_reason = None
    if args.rails_upstream:
        try:
            rails_address = upstream_address(args.rails_upstream)
        except CompareRefusal as refusal:
            # An upstream the shipped edge cannot proxy does not make the
            # run fail: the Rails tier is unavailable, and the comparison
            # is not made.
            rails_reason = str(refusal)
    else:
        rails_reason = "no Rails upstream was supplied"
    if rails_address is None:
        # The edge still has to name an upstream. A dead loopback
        # address is honest: nothing answers there.
        rails_address = "127.0.0.1:%d" % free_port()

    parity = None
    if args.parity_report:
        parity_ok, parity_reason = parity_gate(args.parity_report)
        if not parity_ok:
            print("compare refused: %s" % parity_reason, file=sys.stderr)
            return 4
        parity = {
            "report": Path(args.parity_report).name,
            "evidence": "live_responses_only",
            "recorded_body_used_as_answer": False,
            "result": "equivalent",
            "note": "a live parity verdict compared both live backends "
                    "against the recorded case before this measurement",
        }
    else:
        parity = {
            "report": None,
            "evidence": "none",
            "result": "not_run",
            "note": "no parity report was supplied, so the two tiers' data "
                    "is not proven to be the same data",
        }

    rails_pids = rails_process_set(args.rails_pid, args.rails_container_pid)
    rust_pids = as_pid_list(args.rust_pid)

    credentials = {
        "rails_tier": {"setting": ("--rails-token-file"
                                   if args.rails_token_file else "--token"),
                       "origin": ("file" if args.rails_token_file
                                  else "command-line argument"),
                       "published": False},
        "rust_tier": {"setting": ("--rust-token-file"
                                  if args.rust_token_file else "--token"),
                      "origin": ("file" if args.rust_token_file
                                 else "command-line argument"),
                      "published": False},
        "separate": separate,
        "distinct": rails_token != rust_token,
        "note": ("each tier carried its own credential"
                 if separate else
                 "this local lane gives both tiers the same credential; the "
                 "protected lane gives each tier its own"),
    }
    commands = [
        "python3 tools/parity/perf_bench.py compare --rails-upstream %s"
        " --rust-upstream %s --out-dir %s --concurrency %d --warmup %d"
        " --duration %s --repeats %d" % (
            REDACTED if args.rails_upstream else "<none>",
            args.rust_upstream, args.out_dir, args.concurrency,
            args.warmup, args.duration, args.repeats),
        "the credential is not part of the recorded command: it is never "
        "recorded",
    ]
    return run_comparison(args, send, secrets,
                          rails_upstream=args.rails_upstream,
                          rails_address=rails_address,
                          rails_reason=rails_reason,
                          rails_probe=args.rails_upstream,
                          rust_address=rust_address,
                          rails_token=rails_token, rust_token=rust_token,
                          credentials=credentials, commands=commands,
                          parity=parity, rails_pids=rails_pids,
                          rust_pids=rust_pids,
                          rails_database_url=args.rails_database_url)


def cmd_compare_protected(args, opener=None) -> int:
    """Measure the owner's Rails instance and the candidate through one edge.

    The protected lane. Every setting it needs is the protected
    environment's: the approved endpoint, the Rails credential, the one
    host the owner approves and the candidate's own credential. They are
    read from the environment, so none of them sits in the process table
    or in a command a summary records.

    The lane refuses to run, before it starts anything, when a setting is
    missing -- naming the setting and the command that sets it -- when
    the endpoint is not the approved HTTPS one, when the two credentials
    are the same value, or when there is no parity report proving that
    the two live backends answer the recorded case the same way.

    The two tiers carry separate credentials: the Rails tier carries the
    Rails credential and the Rust tier carries the candidate's own, so
    neither stack ever receives the other's bearer token.

    The approved instance is HTTPS and the shipped edge proxies plain
    HTTP upstreams, so the edge reaches the approved instance through
    the runner-local bridge this lane starts: a loopback listener that
    opens a verified TLS session to the approved endpoint and forwards
    the request and the answer. The bridge is private to the run, and
    its own CPU and memory are named in the measured footprint.

    A tier that could not be measured is a failure of this run, not a
    quiet one: the run exits non-zero and publishes no comparison.
    """
    out_dir = Path(args.out_dir or "perf/compare")
    out_dir.mkdir(parents=True, exist_ok=True)

    refusal = protected_settings_refusal()
    if refusal:
        print("compare refused: %s" % refusal, file=sys.stderr)
        return 4
    settings = {name: (os.environ.get(name) or "").strip()
                for name, _kind, _purpose in PROTECTED_SETTINGS}
    rails_url = settings[RAILS_BASE_URL_ENV]
    rails_token = settings[RAILS_TOKEN_ENV]
    approved_host = settings[RAILS_STAGING_HOST_ENV]
    rust_token = settings[RUST_CANDIDATE_TOKEN_ENV]

    refusal = approved_endpoint_refusal(rails_url, approved_host)
    if refusal:
        print("compare refused: %s" % refusal, file=sys.stderr)
        return 4
    refusal = credential_separation_refusal(rails_token, rust_token)
    if refusal:
        print("compare refused: %s" % refusal, file=sys.stderr)
        return 4
    if any(character.isspace() for character in rails_token + rust_token):
        print("compare refused: a credential must be one bearer token "
              "without whitespace", file=sys.stderr)
        return 4

    if args.preflight:
        # The settings are checked and nothing else happens: the job
        # fails here, before it builds or starts anything, when the
        # protected environment has not been given what the lane needs.
        print("protected comparison preflight: the endpoint, the Rails "
              "credential, the approved host and the candidate's own "
              "credential are present, separate and usable")
        return 0

    # Live parity first: a measurement taken against two backends that do
    # not answer the recorded case the same way is not a comparison.
    parity_ok, parity_reason = parity_gate(args.parity_report)
    if not parity_ok:
        print("compare refused: %s" % parity_reason, file=sys.stderr)
        return 4

    if not args.rust_upstream:
        print("compare refused: no Rust upstream was supplied", file=sys.stderr)
        return 4

    try:
        rust_address = upstream_address(args.rust_upstream)
    except CompareRefusal as refusal:
        print("compare refused: %s" % refusal, file=sys.stderr)
        return 4

    send = opener if opener is not None else strict_opener()
    secrets = protected_values([rails_token, rust_token], [rails_url])

    # The bridge in front of the approved endpoint. The edge reaches the
    # approved instance through it, because the shipped edge proxies
    # plain HTTP upstreams and the approved instance is HTTPS.
    bridge = BridgeProcess(rails_url, rails_token, free_port(),
                           out_dir / "bridge-probe.json", args.timeout)
    started, bridge_reason = bridge.start()
    if started:
        rails_address = "127.0.0.1:%d" % bridge.port
        rails_reason = None
    else:
        # The approved instance could not be reached over TLS. The Rails
        # tier is unavailable with that reason and the comparison is not
        # made; the run says so and exits non-zero.
        rails_address = "127.0.0.1:%d" % free_port()
        rails_reason = bridge_reason

    credentials = {
        "rails_tier": {
            "setting": RAILS_TOKEN_ENV,
            "origin": "the protected environment's secret",
            "published": False,
        },
        "rust_tier": {
            "setting": RUST_CANDIDATE_TOKEN_ENV,
            "origin": "the protected environment's secret or the job's own "
                      "fixture token",
            "published": False,
        },
        "separate": True,
        "distinct": rails_token != rust_token,
        "note": "the two tiers never carry the same credential",
    }
    parity = {
        "report": Path(args.parity_report).name if args.parity_report else None,
        "evidence": "live_responses_only",
        "backends": ["Rust", "Rails"],
        "result": "equivalent",
        "note": "the live parity check ran before this measurement",
    }
    commands = [
        "python3 tools/parity/perf_bench.py compare-protected --rust-upstream %s"
        " --out-dir %s --concurrency %d --warmup %d --duration %s --repeats %d"
        % (args.rust_upstream, args.out_dir, args.concurrency, args.warmup,
           args.duration, args.repeats),
        "the endpoint, the Rails credential and the candidate's credential "
        "come from the environment (%s, %s, %s); the command line carries "
        "none of them" % (RAILS_BASE_URL_ENV, RAILS_TOKEN_ENV,
                          RUST_CANDIDATE_TOKEN_ENV),
    ]
    try:
        return run_comparison(args, send, secrets,
                              rails_upstream=rails_url,
                              rails_address=rails_address,
                              rails_reason=rails_reason,
                              rails_probe=None,
                              rust_address=rust_address,
                              rails_token=rails_token, rust_token=rust_token,
                              credentials=credentials, commands=commands,
                              bridge_pid=bridge.pid() if started else None,
                              parity=parity, rails_pids=[],
                              rust_pids=as_pid_list(args.rust_pid),
                              rails_via_bridge=True)
    finally:
        bridge.stop()


def cmd_pg_load(args, opener=None) -> int:
    sampler = PgLoadSampler(args.database_url, interval=args.interval)
    sampler.start()
    time.sleep(args.seconds)
    print(json.dumps(sampler.stop(), indent=2))
    return 0


def main(argv=None, opener=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)

    bench = sub.add_parser("bench", help="benchmark one configuration")
    bench.add_argument("--url", required=True)
    bench.add_argument("--token", required=True)
    bench.add_argument("--label", required=True)
    bench.add_argument("--expected-backend", help="x-star-edge-backend value "
                     "that counts as the intended backend")
    bench.add_argument("--out-dir", required=True)
    bench.add_argument("--concurrency", type=int, default=6)
    bench.add_argument("--warmup", type=int, default=40)
    bench.add_argument("--duration", type=float, default=8.0)
    bench.add_argument("--repeats", type=int, default=2)
    bench.add_argument("--timeout", type=float, default=10.0)
    bench.add_argument("--note", default="")
    bench.add_argument("--server-pid", help="pid of the server process, for "
                     "CPU and RSS accounting")
    bench.add_argument("--database-url", help="PostgreSQL URL for load sampling")
    bench.set_defaults(func=cmd_bench)

    # The comparison driver: two tiers of one listing through one front
    # edge. The edge is rendered and started by the driver, so the tier
    # it serves can be flipped without touching a deployed site.
    compare = sub.add_parser("compare",
                              help="measure the Rails tier and the Rust tier "
                                   "of one listing through one front edge")
    compare.add_argument("--rails-upstream",
                         help="base URL of the Rails instance the edge "
                              "defaults to; a plain http URL, because the "
                              "shipped edge proxies plain HTTP upstreams. "
                              "Without it the Rails tier is reported "
                              "unavailable")
    compare.add_argument("--rust-upstream", required=True,
                         help="base URL of the star-http instance the "
                              "enabled pair reaches")
    compare.add_argument("--token",
                         help="the bearer token both tiers carry when they "
                              "carry the same one; --rails-token-file and "
                              "--rust-token-file give each tier its own")
    compare.add_argument("--rails-token-file",
                         help="file the Rails tier's bearer token is read "
                              "from; a tier that runs in a container mints "
                              "its credential inside that container")
    compare.add_argument("--rust-token-file",
                         help="file the Rust tier's bearer token is read "
                              "from")
    compare.add_argument("--out-dir", required=True)
    compare.add_argument("--concurrency", type=int, default=6)
    compare.add_argument("--warmup", type=int, default=40)
    compare.add_argument("--duration", type=float, default=8.0)
    compare.add_argument("--repeats", type=int, default=2)
    compare.add_argument("--timeout", type=float, default=10.0)
    compare.add_argument("--note", default="")
    compare.add_argument("--nginx", default="/usr/sbin/nginx",
                         help="the nginx binary that runs the rendered edge")
    compare.add_argument("--rails-pid", type=int,
                         help="pid of a Rails process on this host, for the "
                              "combined footprint; a remote instance has "
                              "none, and the combined total is then "
                              "unavailable")
    compare.add_argument("--rails-container-pid", type=int,
                         help="pid on this host of the init process of the "
                              "container the Rails tier runs in; the tier's "
                              "CPU and memory are the CPU and the memory of "
                              "that container's whole process set")
    compare.add_argument("--rust-pid", type=int,
                         help="pid of the star-http process on this host, for "
                              "the combined footprint")
    compare.add_argument("--database-url",
                         help="PostgreSQL URL of the candidate's database, for "
                              "load sampling")
    compare.add_argument("--rails-database-url",
                         help="PostgreSQL URL of the Rails tier's own "
                              "database, for load sampling; the two tiers "
                              "rarely share one, and the load of a database "
                              "that is not the tier's own is not the "
                              "tier's load")
    compare.add_argument("--parity-report",
                         help="the live verdict that the two backends answer "
                              "the recorded case the same way; the lane "
                              "publishes no comparison without one")
    compare.set_defaults(func=cmd_compare)

    # The protected lane: the same two tiers, against the owner's own
    # Rails instance. Every setting it needs comes from the protected
    # environment, so none of them is a command-line argument.
    protected = sub.add_parser(
        "compare-protected",
        help="measure the approved Rails instance and the Rust candidate "
             "through one front edge, with the protected environment's own "
             "settings and two separate credentials")
    protected.add_argument("--rust-upstream",
                            help="base URL of the star-http instance the "
                                 "enabled pair reaches")
    protected.add_argument("--out-dir", default="perf/compare")
    protected.add_argument("--preflight", action="store_true",
                            help="check the protected settings and stop; "
                                 "nothing is built, started or measured")
    protected.add_argument("--parity-report",
                            help="the strict release verdict of the "
                                 "equivalence checker; the lane measures "
                                 "nothing without one")
    protected.add_argument("--concurrency", type=int, default=6)
    protected.add_argument("--warmup", type=int, default=40)
    protected.add_argument("--duration", type=float, default=8.0)
    protected.add_argument("--repeats", type=int, default=2)
    protected.add_argument("--timeout", type=float, default=10.0)
    protected.add_argument("--note", default="")
    protected.add_argument("--nginx", default="/usr/sbin/nginx",
                            help="the nginx binary that runs the rendered edge")
    protected.add_argument("--rails-pid", type=int,
                            help="pid of a Rails process on this host, for the "
                                 "combined footprint; a remote instance has "
                                 "none, and the combined total is then "
                                 "unavailable")
    protected.add_argument("--rust-pid", type=int,
                            help="pid of the star-http process on this host, "
                                 "for the combined footprint")
    protected.add_argument("--database-url",
                            help="PostgreSQL URL for load sampling")
    protected.set_defaults(func=cmd_compare_protected)

    # The runner-local bridge in front of the approved HTTPS endpoint. It
    # is its own process, so its CPU and memory are its own; the endpoint
    # and the one credential it accepts come from the environment.
    bridge = sub.add_parser("tls-bridge",
                             help="serve the runner-local HTTP-to-HTTPS "
                                  "bridge in front of the approved endpoint")
    bridge.add_argument("--port", type=int, required=True)
    bridge.add_argument("--probe-out",
                         help="file the probe's verdict is written to")
    bridge.add_argument("--timeout", type=float, default=10.0)
    bridge.set_defaults(func=cmd_tls_bridge)

    # The staging-safe lane takes no endpoint and no credential on the
    # command line: both are the protected environment's and come from the
    # environment, so neither sits in the process table nor in the command
    # a summary records.
    safe = sub.add_parser("staging-safe",
                          help="benchmark a staging endpoint without "
                               "disclosing it")
    safe.add_argument("--label", required=True)
    safe.add_argument("--expected-backend", required=True,
                      help="x-star-edge-backend value that counts as the "
                           "intended backend; required, because without it a "
                           "wrong-backend answer cannot be told apart from a "
                           "correct one")
    safe.add_argument("--out-dir", required=True)
    safe.add_argument("--concurrency", type=int, default=6)
    safe.add_argument("--warmup", type=int, default=40)
    safe.add_argument("--duration", type=float, default=8.0)
    safe.add_argument("--repeats", type=int, default=2)
    safe.add_argument("--timeout", type=float, default=10.0)
    safe.add_argument("--note", default="")
    safe.add_argument("--server-pid", help="pid of a process this harness "
                     "owns, for CPU and RSS accounting; CPU and RSS stay "
                     "unavailable when it is not supplied")
    safe.set_defaults(func=cmd_staging_safe)

    pg = sub.add_parser("pg-load", help="sample pg_stat_database deltas")
    pg.add_argument("--database-url", required=True)
    pg.add_argument("--seconds", type=float, default=5.0)
    pg.add_argument("--interval", type=float, default=0.25)
    pg.set_defaults(func=cmd_pg_load)

    self_test = sub.add_parser("self-test", help="prove the measurement core")
    self_test.set_defaults(func=cmd_self_test)

    args = parser.parse_args(argv)
    return args.func(args, opener=opener)


if __name__ == "__main__":
    sys.exit(main())
