#!/usr/bin/env python3
"""The stub Canvas origin for the pilot-posture browser journey.

Why this exists
---------------
The port's front edge (`migration/crates/star-proxy/src/edge.rs`) decides, for
every request, which backend answers: in `rails-default` the requests on the
`STAR_EDGE_RUST_ROUTES` allowlist are answered by Rust and everything else is
forwarded to the Rails instance behind `STAR_CANVAS_ORIGIN`. Every answer then
carries `x-star-edge-backend: rust` or `x-star-edge-backend: canvas`, so which
backend answered can be told apart without guessing from the body.

This stub is that Rails instance's stand-in, and it exists for exactly one
reason: to be the thing the journey must NOT reach. It is not a mock of the
journey — the journey drives the real `star-http` binary against the real
PostgreSQL service, with no route interception anywhere. The stub only answers
what the edge forwards to it, and it records every request it answers, so the
journey can assert:

  * every request the journey made was answered by Rust
    (`x-star-edge-backend: rust`), and
  * the fallback was consulted for no request the port owns — the recorded hit
    log holds no entry for a journey path, and none for a request the edge
    would have decided for the port either, and
  * the attribution is discriminating rather than a constant: a path that is
    deliberately NOT on the allowlist IS forwarded here, comes back stamped
    `canvas`, and shows up in the hit log exactly once.

The hit log may legitimately hold traffic for a path the pilot left to Rails
(a path the allowlist does not name): the pilot posture forwards those, and
the stub is what answers them. That is the posture working. What must never
appear in the log is a path the port owns — the journey's own paths, or the
shell's own traffic that the port answers in the historical posture.

The marker header follows the convention the repo's own edge checks use
(`migration/tools/parity/star_edge_check.py`): the upstream answers with
`X-Upstream-Marker`, so "the upstream was never consulted" is a number, not a
guess.

Usage:
    python3 browser-smoke/edge/stub_canvas.py --port 18091 --hits /tmp/hits.jsonl
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# The marker the repo's edge checks use to tell the upstream apart.
MARKER_HEADER = "X-Upstream-Marker"
MARKER_VALUE = "the-upstream-answered-this"

_lock = threading.Lock()
_hits_path: str | None = None

# The namespace the workflow's own readiness probe uses. It is not traffic the
# edge forwarded, so it is not recorded: the hit log holds forwarded traffic
# only, which is what the journey asserts about.
PROBE_PREFIX = "/__stub_"


def _record(method: str, path: str, query: str) -> None:
    """Append one answered request to the hit log (JSON lines)."""
    if not _hits_path or path.startswith(PROBE_PREFIX):
        return
    entry = {"method": method, "path": path, "query": query}
    with _lock:
        with open(_hits_path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(entry, sort_keys=True) + "\n")
            handle.flush()


class StubCanvasHandler(BaseHTTPRequestHandler):
    # The stub answers every method: the edge may forward a GET, a POST or a
    # DELETE, and the journey's control probe must be answerable whatever it is.
    protocol_version = "HTTP/1.1"

    def _answer(self) -> None:
        path, _, query = self.path.partition("?")
        length = int(self.headers.get("Content-Length") or 0)
        if length:
            # Drain the body so the connection stays usable; the bytes are the
            # stub's business, not the journey's.
            self.rfile.read(length)

        _record(self.command, path, query)

        # The shell's client-side route-data probe. The port does not serve it
        # either — it answers 404 — so the stub answers 404 too: the pilot
        # posture must not make a path the port does not own behave
        # differently from the historical posture, where the port answered it.
        # The marker header is still sent, so the probe is still visible in the
        # hit log.
        is_route_data = path.endswith("/__data.json")
        status = 404 if is_route_data else 200

        body = json.dumps(
            {
                "backend": "stub_canvas",
                "method": self.command,
                "path": path,
                **({"error": "not found"} if is_route_data else {}),
            },
            sort_keys=True,
        ).encode("utf-8")

        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header(MARKER_HEADER, MARKER_VALUE)
        self.end_headers()
        self.wfile.write(body)

    do_GET = _answer
    do_POST = _answer
    do_PUT = _answer
    do_PATCH = _answer
    do_DELETE = _answer
    do_HEAD = _answer
    do_OPTIONS = _answer

    def log_message(self, fmt: str, *args) -> None:  # noqa: A002 - stdlib name
        # One line per answer, with the method and path only: no headers, no
        # cookies, no body — nothing that could carry a credential into the CI log.
        sys.stderr.write("stub-canvas %s\n" % (fmt % args))


def main() -> int:
    global _hits_path

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=18091)
    parser.add_argument(
        "--hits",
        default=os.environ.get("STAR_STUB_HITS", ""),
        help="JSON-lines file the answered requests are appended to",
    )
    args = parser.parse_args()

    _hits_path = args.hits or None
    if _hits_path:
        # Start from an empty log so a re-run never inherits an earlier run's hits.
        with open(_hits_path, "w", encoding="utf-8"):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", args.port), StubCanvasHandler)
    server.daemon_threads = True
    sys.stderr.write("stub-canvas listening on 127.0.0.1:%d\n" % args.port)
    sys.stderr.flush()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
