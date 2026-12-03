#!/usr/bin/env python3
"""Check the pilot edge: Rails by default, Rust by explicit allowlist.

`front_door_check.py` proves the historical posture: the port answers what
it owns and delegates the rest. This check proves the pilot inversion of it
(`STAR_EDGE_MODE=rails-default`): Rails answers every request unless its
`METHOD /path` pair is explicitly enabled for Rust
(`STAR_EDGE_RUST_ROUTES`), and the decision is made before request handling
— a request decided for Rust is never retried on Rails, and one decided for
Rails never reaches Rust.

It starts the real binary against a mock upstream — a stand-in for the
Canvas instance — and checks, run by run:

* **Rails default** — with an empty allowlist, a pair the port owns is
  answered by the upstream anyway.
* **Enabled GET** — with `GET /api/v1/courses` enabled, the pair is answered
  by the port (the upstream is never consulted), and a **non-enabled method
  on the same path** (`POST`) is still answered by the upstream.
* **The copy the port answers from** — the port's database is a separate
  copy of Canvas' own, so the edge asks it whether the copy can be
  vouched for before it lets the port answer. A copy with no freshness
  generation, or one older than the bound, is sent to the upstream
  instead: an unverified copy is not a fresh copy. This check writes the
  generation row before the enabled GET, because the point of the case is
  the ROUTING, not the freshness rule — `star_edge_freshness_check.py`
  proves that rule on its own.
* **The one switch** — `STAR_EDGE_MODE=rails-all` sends the enabled pair
  back to the upstream too; `/health` stays the edge's own.
* **No origin** — with `STAR_CANVAS_ORIGIN` unset, forwarding is *disabled*,
  not rolled back: the pair the policy decided for Rails fails 503 naming
  the missing variable, and an enabled pair would still be answered by the
  port.

Every answer in a pilot mode carries `x-star-edge-backend`, naming the
backend that answered — that is how the upstream's answers and the port's
are told apart without guessing from the body.

Usage:
    rails_default_edge_check.py --binary target/release/star-http \
        --database-url ... --jwt-secret ...
"""
from __future__ import annotations

import argparse
import http.server
import json
import os
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

MARKER_HEADER = "X-Upstream-Marker"
MARKER_VALUE = "the-upstream-answered-this"
BACKEND_HEADER = "x-star-edge-backend"
PROBE_PATH = "/api/v1/courses"  # a pair the port owns
ENABLED_PAIR = "GET /api/v1/courses"
HITS: list[str] = []
HITS_LOCK = threading.Lock()


class MockRails(http.server.BaseHTTPRequestHandler):
    """A stand-in for the Canvas instance the pilot edge forwards to."""

    def _answer(self) -> None:
        with HITS_LOCK:
            HITS.append(self.path)
        body = json.dumps({"backend": "rails", "path": self.path}).encode()
        self.send_response(200)
        self.send_header(MARKER_HEADER, MARKER_VALUE)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    # The http.server API names handlers after the methods.
    def do_GET(self):  # noqa: N802
        self._answer()

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        self._answer()

    def log_message(self, *args):  # noqa: A003 - silence the access log
        pass


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_for(url: str, timeout: float = 60.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2):
                return True
        except urllib.error.HTTPError:
            return True
        except Exception:
            time.sleep(0.5)
    return False


def request(url: str, data: bytes | None = None):
    """Fetch a URL and return its status, its headers and its body.

    The headers are the message itself, not a plain dict: HTTP header names
    are case-insensitive and the answers write them lowercased, so a lookup
    has to be case-insensitive too.
    """
    method = "POST" if data is not None else "GET"
    req = urllib.request.Request(url, data=data, method=method)
    try:
        with urllib.request.urlopen(req, timeout=10) as response:
            return response.status, response.headers, response.read().decode()
    except urllib.error.HTTPError as error:
        return error.code, error.headers, error.read().decode()


def trust_the_copy(database_url: str) -> None:
    """Record that the port's copy of Canvas' database is fresh.

    The edge reads one row per scope from the port's own database to decide
    whether the copy can be vouched for. Writing it here is what lets the
    port answer an enabled pair; without it the pair goes to the upstream.
    """
    import psycopg

    with psycopg.connect(database_url) as connection:
        with connection.cursor() as cursor:
            cursor.execute(
                "INSERT INTO sync_generations (scope, generation, applied_at, state, source_id) "
                "VALUES ('default', 1, now(), 'ok', 'rails_default_edge_check') "
                "ON CONFLICT (scope) DO UPDATE SET generation = sync_generations.generation + 1, "
                "applied_at = now(), state = 'ok', source_id = EXCLUDED.source_id"
            )


def doubt_the_copy(database_url: str) -> None:
    """Take the freshness generation away, so the copy cannot be vouched for."""
    import psycopg

    with psycopg.connect(database_url) as connection:
        with connection.cursor() as cursor:
            cursor.execute("DELETE FROM sync_generations WHERE scope = 'default'")


def hits() -> int:
    with HITS_LOCK:
        return len(HITS)


class Run:
    """One run of the real binary in one pilot configuration."""

    def __init__(
        self,
        binary: str,
        database_url: str,
        jwt_secret: str,
        origin: str | None,
        mode: str,
        rust_routes: str | None,
    ) -> None:
        env = dict(os.environ)
        env["DATABASE_URL"] = database_url
        env["STAR_JWT_SECRET"] = jwt_secret
        env["STAR_EDGE_MODE"] = mode
        if rust_routes is not None:
            env["STAR_EDGE_RUST_ROUTES"] = rust_routes
        else:
            env.pop("STAR_EDGE_RUST_ROUTES", None)
        if origin is not None:
            env["STAR_CANVAS_ORIGIN"] = origin
        else:
            env.pop("STAR_CANVAS_ORIGIN", None)
        env["STAR_PORT"] = str(free_port())
        self.url = f"http://127.0.0.1:{env['STAR_PORT']}"
        self.process = subprocess.Popen(
            [binary], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )

    def __enter__(self) -> "Run":
        if not wait_for(f"{self.url}/health"):
            raise RuntimeError("the edge did not start")
        return self

    def __exit__(self, *exc) -> None:
        self.process.terminate()
        self.process.wait(timeout=10)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True)
    parser.add_argument("--database-url", required=True)
    parser.add_argument("--jwt-secret", required=True)
    args = parser.parse_args()

    upstream_port = free_port()
    upstream = http.server.ThreadingHTTPServer(("127.0.0.1", upstream_port), MockRails)
    threading.Thread(target=upstream.serve_forever, daemon=True).start()
    origin = f"http://127.0.0.1:{upstream_port}"

    failures: list[str] = []

    def check(label: str, ok: bool, detail: str) -> None:
        if ok:
            print(f"pilot edge: ok — {label}")
        else:
            failures.append(f"{label}: {detail}")

    try:
        # 1. Rails default: an empty allowlist sends even a pair the port
        #    owns to the upstream.
        with Run(
            args.binary, args.database_url, args.jwt_secret, origin, "rails-default", None
        ) as run:
            status, headers, body = request(f"{run.url}{PROBE_PATH}")
            check(
                "an empty allowlist sends a pair the port owns to the upstream",
                headers.get(MARKER_HEADER) == MARKER_VALUE
                and headers.get(BACKEND_HEADER) == "canvas",
                f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
                f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
            )

        # 2. An enabled GET is answered by the port; a non-enabled method on
        #    the same path is still the upstream's.
        with Run(
            args.binary,
            args.database_url,
            args.jwt_secret,
            origin,
            "rails-default",
            ENABLED_PAIR,
        ) as run:
            # 2a. The port's copy cannot be vouched for, so the pair goes to
            #     the upstream even though the allowlist enables it. The
            #     upstream is consulted, and the answer says so.
            doubt_the_copy(args.database_url)
            before = hits()
            status, headers, body = request(f"{run.url}{PROBE_PATH}")
            check(
                "an enabled GET whose copy cannot be vouched for goes to the upstream",
                headers.get(MARKER_HEADER) == MARKER_VALUE
                and headers.get(BACKEND_HEADER) == "canvas"
                and hits() == before + 1,
                f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
                f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
            )

            # 2b. The copy is fresh, so the port answers the enabled pair and
            #     the upstream is never consulted.
            trust_the_copy(args.database_url)
            before = hits()
            status, headers, body = request(f"{run.url}{PROBE_PATH}")
            check(
                "an enabled GET is answered by the port and the upstream is never consulted",
                headers.get(BACKEND_HEADER) == "rust"
                and headers.get(MARKER_HEADER) is None
                and hits() == before,
                f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
                f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
            )
            status, headers, body = request(f"{run.url}{PROBE_PATH}", data=b"{}")
            check(
                "a method that is not enabled on the same path goes to the upstream",
                headers.get(MARKER_HEADER) == MARKER_VALUE
                and headers.get(BACKEND_HEADER) == "canvas",
                f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
                f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
            )

        # 3. The one switch sends every pair back to the upstream, enabled
        #    ones included; the edge's own probe stays the edge's.
        with Run(
            args.binary,
            args.database_url,
            args.jwt_secret,
            origin,
            "rails-all",
            ENABLED_PAIR,
        ) as run:
            status, headers, body = request(f"{run.url}{PROBE_PATH}")
            check(
                "the switch sends an enabled pair back to the upstream",
                headers.get(MARKER_HEADER) == MARKER_VALUE
                and headers.get(BACKEND_HEADER) == "canvas",
                f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
                f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
            )
            status, headers, body = request(f"{run.url}/health")
            healthy = json.loads(body).get("status") == "ok"
            check(
                "the edge's own /health stays the edge's under the switch",
                status == 200 and healthy and headers.get(BACKEND_HEADER) == "rust",
                f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
                f"body {body[:120]!r}",
            )

        # 4. Without an origin, forwarding is disabled — not rolled back.
        with Run(
            args.binary, args.database_url, args.jwt_secret, None, "rails-default", None
        ) as run:
            status, headers, body = request(f"{run.url}{PROBE_PATH}")
            check(
                "without an origin the upstream-bound pair fails 503 naming the variable",
                status == 503 and "STAR_CANVAS_ORIGIN" in body,
                f"status {status}, body {body[:160]!r}",
            )
            status, headers, body = request(f"{run.url}/health")
            check(
                "the edge keeps answering its own probe without an origin",
                status == 200 and json.loads(body).get("status") == "ok",
                f"status {status}, body {body[:120]!r}",
            )
    except Exception as error:  # noqa: BLE001 - the check reports, not crashes
        failures.append(f"the check could not run: {error}")
    finally:
        upstream.shutdown()

    for failure in failures:
        print(f"pilot edge: {failure}", file=sys.stderr)
    if failures:
        return 1
    print("pilot edge: Rails answers by default, Rust answers the enabled pairs")
    return 0


if __name__ == "__main__":
    sys.exit(main())
