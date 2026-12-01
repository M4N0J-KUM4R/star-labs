#!/usr/bin/env python3
"""Check the staging front edge: the routing switch outside star-http.

`rails_default_edge_check.py` proves the pilot edge inside star-http: the
policy routes Rails-by-default and `STAR_EDGE_MODE=rails-all` rolls every
pair back — but that switch lives inside the binary. If star-http cannot
start, or its PostgreSQL is unavailable, there is no process left to route
anything anywhere.

This check proves the front edge outside the binary
(`infra/star-edge/nginx.conf`): nginx answers every request with Rails
unless the pair is enabled in the allowlist file, and the rollback is the
shipped `star-edge-rollback.sh` — empty the map, reload nginx — which
needs nothing from star-http. The check renders the shipped configuration
with its own addresses (every substituted literal must appear exactly
once in the shipped file, or the check refuses to run: a stale check is
worse than a failing one), starts the real binary behind it in its
historical posture, and proves, run by run:

* **Safe install** — the shipped map enables nothing; even the candidate
  GET reaches Rails.
* **The pilot** — after explicitly enabling one GET in the test map,
  the enabled GET reaches star-http and the upstream is never consulted
  — a 401 included: an error answer is not retried on Rails. A POST on
  the same path reaches the upstream, and so does a GET on another path
  the port owns: writes and everything not enabled stay on Rails.
* **Rust stops** — star-http is terminated, and a restart whose
  PostgreSQL is unavailable never comes up (the binary connects and
  migrates before it listens). The edge's own /health keeps answering,
  other requests keep reaching the upstream — Rails answers everything
  the edge did not enable, while Rust is down — and the enabled GET
  fails with the edge's own 502, visibly: never silently answered by
  Rails.
* **The switch** — the shipped rollback script, run exactly as staged
  with the edge's own addresses, sends the same URL to the upstream while
  star-http is still down, and the write keeps reaching the upstream.

The upstream is distinguishable: it answers with an `X-Upstream-Marker`
header, and every routed answer carries `x-star-edge-backend` naming the
backend the edge chose (`rust`/`canvas`) — with `always`, so a 401 still
names its backend. The edge's own /health carries no stamp. A 502 stamp
names the choice, not an upstream that actually answered.

Usage (the real binary, as in CI):
    star_edge_check.py --binary target/release/star-http \
        --database-url ... --jwt-secret ...
"""
from __future__ import annotations

import argparse
import http.server
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

MARKER_HEADER = "X-Upstream-Marker"
MARKER_VALUE = "the-upstream-answered-this"
BACKEND_HEADER = "x-star-edge-backend"
ENABLED_PATH = "/api/v1/courses"  # the one enabled pilot pair's path
OTHER_PATH = "/api/v1/users"  # a path the port owns, but not enabled
HITS: list[str] = []
HITS_LOCK = threading.Lock()

SHIP_DIR = Path(__file__).resolve().parents[3] / "infra" / "star-edge"
SHIPPED_CONF = SHIP_DIR / "nginx.conf"
SHIPPED_MAP = SHIP_DIR / "enabled.map"
SHIPPED_SWITCH = SHIP_DIR / "star-edge-rollback.sh"


class MockRails(http.server.BaseHTTPRequestHandler):
    """A stand-in for the Rails instance the front edge defaults to."""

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


def port_is_open(port: int) -> bool:
    with socket.socket() as sock:
        sock.settimeout(1.0)
        return sock.connect_ex(("127.0.0.1", port)) == 0


def wait_for_port_closed(port: int, timeout: float = 10.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if not port_is_open(port):
            return True
        time.sleep(0.25)
    return not port_is_open(port)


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
    """Fetch a URL and return its status, its headers and its body."""
    method = "POST" if data is not None else "GET"
    req = urllib.request.Request(url, data=data, method=method)
    try:
        with urllib.request.urlopen(req, timeout=10) as response:
            return response.status, response.headers, response.read().decode()
    except urllib.error.HTTPError as error:
        return error.code, error.headers, error.read().decode()


def hits() -> int:
    with HITS_LOCK:
        return len(HITS)


def render_conf(
    shipped: str, replacements: dict[str, str], source: Path
) -> str:
    """Substitute the shipped configuration's environment-specific values.

    Every literal must appear exactly once: a missing one means the
    shipped configuration changed and this check must be updated, and a
    repeated one means the substitution would be wrong. Refusing to run
    on drift is the point — a check that silently renders something other
    than what staging runs proves nothing.
    """
    text = shipped
    for literal, value in replacements.items():
        count = text.count(literal)
        if count != 1:
            raise SystemExit(
                f"the check could not render {source}: `{literal}` "
                f"appears {count} times, exactly once expected — the "
                "configuration and the check have drifted; update the check"
            )
        text = text.replace(literal, value)
    return text


class RustRun:
    """The real star-http binary, in its historical posture.

    No STAR_EDGE_MODE, no STAR_CANVAS_ORIGIN: behind the front edge the
    binary decides nothing, and a pair enabled on the edge by mistake
    answers its own 404 — visibly, never silently from Rails.
    """

    def __init__(
        self, binary: str, database_url: str, jwt_secret: str
    ) -> None:
        env = dict(os.environ)
        env["DATABASE_URL"] = database_url
        env["STAR_JWT_SECRET"] = jwt_secret
        env.pop("STAR_EDGE_MODE", None)
        env.pop("STAR_EDGE_RUST_ROUTES", None)
        env.pop("STAR_CANVAS_ORIGIN", None)
        env["STAR_PORT"] = str(free_port())
        self.port = env["STAR_PORT"]
        self.url = f"http://127.0.0.1:{self.port}"
        self.process = subprocess.Popen(
            [binary], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )

    def start(self) -> "RustRun":
        if not wait_for(f"{self.url}/health"):
            raise RuntimeError("star-http did not start")
        return self

    def stop(self) -> None:
        self.process.terminate()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=10)
        if not wait_for_port_closed(int(self.port)):
            raise RuntimeError("star-http did not stop")


class Edge:
    """The front edge: the shipped nginx configuration, rendered for this
    run's addresses, run by the real nginx binary."""

    def __init__(self, nginx: str, prefix: Path, conf: Path, port: int) -> None:
        self.nginx, self.prefix, self.conf, self.port = nginx, prefix, conf, port
        self.url = f"http://127.0.0.1:{port}"
        started = subprocess.run(
            [nginx, "-c", str(conf), "-p", str(prefix)],
            capture_output=True,
            text=True,
        )
        if started.returncode != 0:
            raise RuntimeError(
                "nginx refused the rendered configuration: "
                f"{started.stderr.strip() or started.stdout.strip()}"
            )
        if not wait_for(f"{self.url}/health"):
            log = prefix / "error.log"
            detail = log.read_text() if log.exists() else "no error log"
            raise RuntimeError(f"the front edge did not start: {detail}")

    def reload(self) -> None:
        subprocess.run(
            [self.nginx, "-c", str(self.conf), "-p", str(self.prefix), "-s", "reload"],
            check=True,
        )

    def run_the_shipped_switch(self) -> None:
        """The rollback exactly as staged, pointed at this run's prefix.

        In staging the script runs as root against /etc/star-edge and
        reloads through systemd; here it gets the same prefix the edge
        runs from and reloads directly. The unit's ExecReload is the same
        nginx reload the script runs, so the tested switch is the staged
        switch.
        """
        env = dict(os.environ)
        env["STAR_EDGE_PREFIX"] = str(self.prefix)
        env["STAR_EDGE_CONF"] = str(self.conf)
        env["STAR_EDGE_NGINX"] = self.nginx
        env["STAR_EDGE_UNIT"] = ""
        subprocess.run(["/bin/bash", str(SHIPPED_SWITCH)], env=env, check=True)

    def stop(self) -> None:
        subprocess.run(
            [self.nginx, "-c", str(self.conf), "-p", str(self.prefix), "-s", "quit"],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        # The quit signal is graceful; if the master is still alive a
        # moment later, end it directly so the check never leaks a
        # listener onto the next run — the check is repeatable.
        time.sleep(0.5)
        pidfile = self.prefix / "nginx.pid"
        try:
            pid = int(pidfile.read_text())
        except (FileNotFoundError, ValueError):
            return
        try:
            os.kill(pid, 15)
        except ProcessLookupError:
            pass


def active_map_entries(text: str) -> list[str]:
    return [
        line.strip()
        for line in text.splitlines()
        if line.strip() and not line.strip().startswith("#")
    ]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True)
    parser.add_argument("--database-url", required=True)
    parser.add_argument("--jwt-secret", required=True)
    # nginx-light is what the workflow installs; the flag lets an
    # unpacked nginx or another prefix be pointed at instead.
    parser.add_argument("--nginx", default="/usr/sbin/nginx")
    # The window a star-http whose PostgreSQL is unavailable is given to
    # prove it never comes up. The binary's pool acquire timeout is 10s,
    # so the window must exceed it or the check would pass while the
    # binary was still retrying.
    parser.add_argument("--startup-window", type=float, default=15.0)
    args = parser.parse_args()

    upstream_port = free_port()
    upstream = http.server.ThreadingHTTPServer(
        ("127.0.0.1", upstream_port), MockRails
    )
    threading.Thread(target=upstream.serve_forever, daemon=True).start()

    failures: list[str] = []

    def check(label: str, ok: bool, detail: str) -> None:
        if ok:
            print(f"front edge: ok — {label}")
        else:
            failures.append(f"{label}: {detail}")

    prefix = Path(tempfile.mkdtemp(prefix="star-edge-check."))
    edge: Edge | None = None
    rust: RustRun | None = None
    dead_rust: RustRun | None = None
    try:
        # A PostgreSQL address nothing listens on: the binary connects and
        # migrates before it listens, so an unavailable PostgreSQL means
        # it never comes up at all.
        dead_port = free_port()
        dead_database_url = f"postgres://star:edge@127.0.0.1:{dead_port}/star"

        # star-http first: the rendered configuration names its port.
        rust = RustRun(
            args.binary, args.database_url, args.jwt_secret
        ).start()

        edge_port = free_port()
        conf = prefix / "nginx.conf"
        conf.write_text(
            render_conf(
                SHIPPED_CONF.read_text(),
                {
                    "listen 8081;": f"listen {edge_port};",
                    "server canvas.internal:3000;": (
                        f"server 127.0.0.1:{upstream_port};"
                    ),
                    "server 127.0.0.1:8080;": f"server 127.0.0.1:{rust.port};",
                    "include /etc/star-edge/enabled.map;": (
                        f"include {prefix}/enabled.map;"
                    ),
                    "pid /run/star-edge/nginx.pid;": f"pid {prefix}/nginx.pid;",
                    "error_log /var/log/star-edge/error.log;": (
                        f"error_log {prefix}/error.log;"
                    ),
                    "access_log /var/log/star-edge/access.log;": (
                        f"access_log {prefix}/access.log;"
                    ),
                    "client_body_temp_path /var/lib/star-edge/body;": (
                        f"client_body_temp_path {prefix}/body;"
                    ),
                    "proxy_temp_path /var/lib/star-edge/proxy;": (
                        f"proxy_temp_path {prefix}/proxy;"
                    ),
                    "fastcgi_temp_path /var/lib/star-edge/fastcgi;": (
                        f"fastcgi_temp_path {prefix}/fastcgi;"
                    ),
                    "uwsgi_temp_path /var/lib/star-edge/uwsgi;": (
                        f"uwsgi_temp_path {prefix}/uwsgi;"
                    ),
                    "scgi_temp_path /var/lib/star-edge/scgi;": (
                        f"scgi_temp_path {prefix}/scgi;"
                    ),
                },
                SHIPPED_CONF,
            )
        )
        # Prove the shipping default before introducing the staging opt-in.
        allowlist = prefix / "enabled.map"
        shipped = SHIPPED_MAP.read_text()
        allowlist.write_text(shipped)
        entries = active_map_entries(shipped)
        check("the shipped allowlist enables no Rust routes", not entries, str(entries))
        edge = Edge(args.nginx, prefix, conf, edge_port)

        url = f"{edge.url}{ENABLED_PATH}"
        before = hits()
        status, headers, _ = request(url)
        check(
            "with the shipped map, even the pilot GET goes to Rails",
            status == 200
            and headers.get(BACKEND_HEADER) == "canvas"
            and headers.get(MARKER_HEADER) == MARKER_VALUE
            and hits() == before + 1,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}",
        )

        # Opt in only in the test's temporary deployment. Wait for nginx's
        # asynchronous reload before checking what the active worker answers.
        allowlist.write_text(f'"~^GET {ENABLED_PATH}$" star_edge_rust;\n')
        edge.reload()
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            _, headers, _ = request(url)
            if headers.get(BACKEND_HEADER) == "rust":
                break
            time.sleep(0.25)

        before = hits()
        status, headers, body = request(url)
        check(
            "the enabled GET reaches star-http and the upstream is never "
            "consulted — a 401 included, an error answer is not retried",
            headers.get(BACKEND_HEADER) == "rust"
            and headers.get(MARKER_HEADER) is None
            and status < 500
            and hits() == before,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
            f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
        )

        before = hits()
        status, headers, body = request(f"{edge.url}{ENABLED_PATH}", data=b"{}")
        check(
            "a write on the same path reaches Rails and never Rust — the "
            "method is part of the pair",
            headers.get(MARKER_HEADER) == MARKER_VALUE
            and headers.get(BACKEND_HEADER) == "canvas"
            and status == 200
            and hits() == before + 1,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
            f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
        )

        before = hits()
        status, headers, _ = request(f"{edge.url}/api/v1/Courses")
        check(
            "a differently cased path stays on Rails",
            status == 200
            and headers.get(BACKEND_HEADER) == "canvas"
            and headers.get(MARKER_HEADER) == MARKER_VALUE
            and hits() == before + 1,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}",
        )

        before = hits()
        status, headers, body = request(f"{edge.url}{OTHER_PATH}")
        check(
            "a GET on a path the port owns but the pair does not enable "
            "reaches Rails",
            headers.get(MARKER_HEADER) == MARKER_VALUE
            and headers.get(BACKEND_HEADER) == "canvas"
            and status == 200
            and hits() == before + 1,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
            f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
        )

        status, headers, body = request(f"{edge.url}/health")
        check(
            "the edge's own /health is the edge's: no backend stamp, no "
            "upstream hit",
            status == 200
            and json.loads(body).get("status") == "ok"
            and headers.get(BACKEND_HEADER) is None,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
            f"body {body[:120]!r}",
        )

        # --- Rust stops: the edge keeps serving, and never substitutes ---

        assert rust is not None
        rust.stop()

        dead_rust = RustRun(args.binary, dead_database_url, args.jwt_secret)
        came_up = wait_for(f"{dead_rust.url}/health", timeout=args.startup_window)
        check(
            "a star-http whose PostgreSQL is unavailable never comes up",
            not came_up,
            f"answered /health within {args.startup_window}s on port "
            f"{dead_rust.port}",
        )

        status, headers, body = request(f"{edge.url}/health")
        check(
            "the edge's own /health keeps answering while Rust is down",
            status == 200 and json.loads(body).get("status") == "ok",
            f"status {status}, body {body[:120]!r}",
        )

        before = hits()
        status, headers, body = request(f"{edge.url}{OTHER_PATH}")
        check(
            "while Rust is down, a GET the pair does not enable still "
            "reaches Rails",
            headers.get(MARKER_HEADER) == MARKER_VALUE
            and headers.get(BACKEND_HEADER) == "canvas"
            and status == 200
            and hits() == before + 1,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
            f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
        )

        before = hits()
        status, headers, body = request(f"{edge.url}{ENABLED_PATH}")
        check(
            "while Rust is down, the enabled GET fails with the edge's own "
            "502 — visibly, never silently answered by Rails",
            status == 502
            and headers.get(BACKEND_HEADER) == "rust"
            and headers.get(MARKER_HEADER) is None
            and hits() == before,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
            f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
        )

        # --- The switch: the shipped rollback, while Rust is still down ---

        assert edge is not None
        edge.run_the_shipped_switch()

        # A reload is asynchronous: wait until the pair's answer changes
        # before judging the switch, so the assertion is about the switch
        # and not about worker timing.
        switched = False
        deadline = time.time() + 10.0
        answer = (None, None, None)
        while time.time() < deadline:
            answer = request(f"{edge.url}{ENABLED_PATH}")
            if answer[1].get(MARKER_HEADER) == MARKER_VALUE:
                switched = True
                break
            time.sleep(0.25)
        status, headers, body = answer if answer[0] is not None else (0, {}, "")
        check(
            "the shipped switch sends the same URL to Rails while Rust is "
            "still down",
            switched
            and headers.get(MARKER_HEADER) == MARKER_VALUE
            and headers.get(BACKEND_HEADER) == "canvas"
            and status == 200
            and not port_is_open(int(rust.port))
            and not came_up,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
            f"marker {headers.get(MARKER_HEADER)!r}, rust port "
            f"{rust.port} open={port_is_open(int(rust.port))}, body "
            f"{body[:120]!r}",
        )

        before = hits()
        status, headers, body = request(f"{edge.url}{ENABLED_PATH}", data=b"{}")
        check(
            "after the switch, the write still reaches Rails — Rust is "
            "never in the write path",
            headers.get(MARKER_HEADER) == MARKER_VALUE
            and headers.get(BACKEND_HEADER) == "canvas"
            and status == 200
            and hits() == before + 1,
            f"status {status}, backend {headers.get(BACKEND_HEADER)!r}, "
            f"marker {headers.get(MARKER_HEADER)!r}, body {body[:120]!r}",
        )

        status, headers, body = request(f"{edge.url}/health")
        check(
            "the edge's own /health still answers after the switch",
            status == 200 and json.loads(body).get("status") == "ok",
            f"status {status}, body {body[:120]!r}",
        )
    except Exception as error:  # noqa: BLE001 - the check reports, not crashes
        failures.append(f"the check could not run: {error}")
    finally:
        if edge is not None:
            edge.stop()
        for run in (rust, dead_rust):
            if run is not None and run.process.poll() is None:
                run.process.kill()
                run.process.wait(timeout=10)
        upstream.shutdown()
        shutil.rmtree(prefix, ignore_errors=True)

    for failure in failures:
        print(f"front edge: {failure}", file=sys.stderr)
    if failures:
        return 1
    print(
        "front edge: Rails answers by default, the switch rolls back "
        "while Rust is down"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
