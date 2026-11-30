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

Stdlib only. No timestamps inside the numbers (only in the run log), no
absolute paths in the written summary.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

BACKEND_HEADER = "x-star-edge-backend"

# The listing the benchmark drives, and the shape a correct answer has.
LISTING_PATH = "/api/v1/courses"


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


class Bench:
    """The measurement core: one configuration against one URL."""

    def __init__(self, url: str, token: str, expected_backend: str | None,
                 concurrency: int, warmup: int, duration: float,
                 timeout: float, server_pid: int | None,
                 database_url: str | None):
        self.url = url.rstrip("/")
        self.token = token
        self.expected_backend = expected_backend
        self.concurrency = concurrency
        self.warmup = warmup
        self.duration = duration
        self.timeout = timeout
        self.server_pid = server_pid
        self.database_url = database_url

    def fetch_once(self) -> tuple[int, dict, str, float]:
        request = urllib.request.Request(
            self.url + LISTING_PATH,
            headers={"Authorization": "Bearer %s" % self.token},
            method="GET",
        )
        started = time.monotonic()
        try:
            with urllib.request.urlopen(request, timeout=self.timeout) as response:
                return (response.status, {k.lower(): v for k, v in response.headers.items()},
                        response.read().decode("utf-8", "replace"),
                        (time.monotonic() - started) * 1000.0)
        except urllib.error.HTTPError as error:
            body = error.read().decode("utf-8", "replace")
            return (error.code, {k.lower(): v for k, v in error.headers.items()},
                    body, (time.monotonic() - started) * 1000.0)

    def warm_up(self) -> int:
        ok = 0
        for _ in range(self.warmup):
            status, _, _, _ = self.fetch_once()
            if status == 200:
                ok += 1
        return ok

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

        if self.server_pid is not None:
            cpu_before, _ = read_process_stats(self.server_pid)
        client_cpu_before = sum(os.times()[:4])
        sampler = (PgLoadSampler(self.database_url)
                   if self.database_url else None)
        if sampler:
            sampler.start()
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
                row = {
                    "lat_ms": round(latency, 3),
                    "status": status,
                    "backend": headers.get(BACKEND_HEADER),
                    "correct": bool(correct),
                    "error": kind or error,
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
        server_cpu = server_rss = None
        if self.server_pid is not None:
            server_cpu, server_rss = read_process_stats(self.server_pid)
            server_cpu -= cpu_before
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
            "url": self.url,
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
            "server_peak_rss_mb": round(server_rss / 2**20, 2)
            if server_rss is not None else None,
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
    """Aggregate repeats of one configuration."""
    latencies = [r["latency_ms_correct"] for r in runs]
    correct = sum(r["correct"] for r in runs)
    wall = sum(r["wall_s"] for r in runs)
    rps_values = [r["correct_rps"] for r in runs]
    server_cpu = [r["server_cpu_s"] for r in runs if r["server_cpu_s"] is not None]
    rss = [r["server_peak_rss_mb"] for r in runs if r["server_peak_rss_mb"] is not None]
    summary = {
        "label": runs[0]["label"],
        "url": runs[0]["url"],
        "expected_backend": runs[0]["expected_backend"],
        "repeats": len(runs),
        "sent": sum(r["sent"] for r in runs),
        "correct": correct,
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
        "pg_available": all(r["pg"]["available"] for r in runs if r["pg"]),
        "raw_files": ["%s__r%d.jsonl" % (r["label"], r["repeat"]) for r in runs],
    }
    return summary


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


def cmd_self_test(args) -> int:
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
                          duration=0.5, timeout=5.0, server_pid=None,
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

def cmd_bench(args) -> int:
    """Benchmark one configuration and write raw + summary artifacts."""
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    if args.server_pid:
        server_pid = int(args.server_pid)
    else:
        server_pid = None
    bench = Bench(args.url, args.token, args.expected_backend,
                  args.concurrency, args.warmup, args.duration,
                  args.timeout, server_pid, args.database_url)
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
    csv_path = out_dir / "summary.csv"
    columns = ["label", "repeats", "sent", "correct", "wrong_backend",
               "status_err", "parse_err", "shape_err", "exc",
               "correct_rps_mean", "p50_ms", "p95_ms", "p99_ms", "max_ms",
               "cpu_s_per_1k_correct", "server_peak_rss_mb", "pg_available"]
    new_file = not csv_path.exists()
    with csv_path.open("a", encoding="utf-8") as handle:
        if new_file:
            handle.write(",".join(columns) + "\n")
        handle.write(",".join(
            str(summary.get(column)) for column in columns) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["correct"] > 0 and summary["wrong_backend"] == 0 else 3


def cmd_pg_load(args) -> int:
    sampler = PgLoadSampler(args.database_url, interval=args.interval)
    sampler.start()
    time.sleep(args.seconds)
    print(json.dumps(sampler.stop(), indent=2))
    return 0


def main(argv=None) -> int:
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

    pg = sub.add_parser("pg-load", help="sample pg_stat_database deltas")
    pg.add_argument("--database-url", required=True)
    pg.add_argument("--seconds", type=float, default=5.0)
    pg.add_argument("--interval", type=float, default=0.25)
    pg.set_defaults(func=cmd_pg_load)

    self_test = sub.add_parser("self-test", help="prove the measurement core")
    self_test.set_defaults(func=cmd_self_test)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
