#!/usr/bin/env python3
"""Pre-benchmark equivalence check against the recorded Canvas corpus.

The benchmark harness must not measure a response that Canvas would not
have sent, so before any timing this gate compares one live answer from the
port against the corpus case for the same request:

* **status** — the recorded status code;
* **meaningful headers** — `content-type`, and the `link` header's rel
  structure (the pagination contract), and `x-canvas-user-id`; the volatile
  and diagnostic headers the corpus wildcards (`[..]`) are compared with
  the same wildcard;
* **ordered results** — a JSON array must have the same elements, in the
  same order, each with the same object key order Canvas used; and
* **pagination** — the `link` header must carry the same `rel` entries with
  the same `page`/`per_page` query as the recorded answer.

The expectations are **source-derived, not live-verified**: the corpus was
recorded once from a running Canvas (`rust-anything app record`) and is the
behavioural spec this project treats as the oracle. This tool compares the
port against that recording; it does not prove the recording still matches
a booted Canvas today.

`[..]` in a recorded value is a wildcard matching any run of characters,
the same convention the corpus already uses for volatile values.

Exit codes: 0 equivalent (or --quiet checks passed), 2 not equivalent,
3 the case could not be read or requested at all.

Usage:
    equivalence_check.py --case rust/app-cases/http/courses-get-courses.toml \
        --url http://127.0.0.1:8099 --token "$STAR_REPLAY_TOKEN"

    # compare every recorded listing case and write a JSON verdict file
    equivalence_check.py --cases rust/app-cases/http \
        --listings --url http://127.0.0.1:8099 --token "$STAR_REPLAY_TOKEN" \
        --out perf/equivalence.json
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

WILDCARD = "[..]"

# Headers whose meaning the corpus records but whose exact value is
# process-specific. The recorded value carries the `[..]` wildcard where it
# does; content-type and link are compared structurally (below).
INTERESTING_HEADERS = ("content-type", "link", "x-canvas-user-id")


def wildcard_match(recorded: str, actual: str) -> bool:
    """True when `actual` equals `recorded`, honouring `[..]` wildcards.

    `[..]` matches any run of characters, including none. A recording with
    no wildcard must match exactly.
    """
    if WILDCARD not in recorded:
        return recorded == actual
    parts = recorded.split(WILDCARD)
    # each literal part must appear, in order, and the first and last must
    # anchor the ends of the value
    position = 0
    for index, part in enumerate(parts):
        if not part:
            continue
        if index == 0:
            if not actual.startswith(part):
                return False
            position = len(part)
            continue
        found = actual.find(part, position)
        if found < 0:
            return False
        position = found + len(part)
    if parts[-1] and position != len(actual):
        return False
    return True


def parse_link_header(value: str) -> list[tuple[str, str]]:
    """Split a `link` header into `(url, rel)` pairs, in written order."""
    out: list[tuple[str, str]] = []
    for chunk in value.split(","):
        chunk = chunk.strip()
        if not chunk:
            continue
        url_match = re.match(r"<([^>]*)>", chunk)
        rel_match = re.search(r'rel="([^"]*)"', chunk)
        if not url_match:
            continue
        out.append((url_match.group(1), rel_match.group(1) if rel_match else ""))
    return out


def pagination_fingerprint(value: str) -> list[tuple[str, str]]:
    """The `link` header reduced to `(rel, page-query)` pairs.

    The host and port are wildcards in the corpus, and the page query is the
    contract: which page, which per-page size, and in which rel slots.
    """
    out: list[tuple[str, str]] = []
    for url, rel in parse_link_header(value):
        query = url.split("?", 1)[1] if "?" in url else ""
        page = "&".join(
            p for p in sorted(query.split("&")) if p.startswith(("page=", "per_page="))
        )
        out.append((rel, page))
    return out


def key_order(node) -> list:
    """The object key order of a JSON value, recursively."""
    if isinstance(node, dict):
        return list(node.keys()) + [k for v in node.values() for k in key_order(v)]
    if isinstance(node, list):
        return [k for item in node for k in key_order(item)]
    return []


def ordered_equal(recorded, actual, path: str = "$") -> list[str]:
    """Compare two JSON values with order-sensitivity; return differences.

    Array element order and object key order both matter: Canvas serialises
    with a fixed field order, and a body built through a sorted map comes
    out in a different order (the `serde-json-sorts-keys` trap). Values are
    compared with the corpus `[..]` wildcard where the recording uses it.
    """
    diffs: list[str] = []
    if isinstance(recorded, dict) and isinstance(actual, dict):
        if list(recorded.keys()) != list(actual.keys()):
            missing = [k for k in recorded if k not in actual]
            extra = [k for k in actual if k not in recorded]
            where = path
            if missing or extra:
                where = "%s (missing %s%s)" % (
                    path, missing, ", extra %s" % extra if extra else "")
            diffs.append(
                "key order at %s: expected %s, got %s"
                % (where, list(recorded.keys()), list(actual.keys()))
            )
            return diffs
        for key in recorded:
            diffs.extend(ordered_equal(recorded[key], actual[key], f"{path}.{key}"))
        return diffs
    if isinstance(recorded, list) and isinstance(actual, list):
        if len(recorded) != len(actual):
            diffs.append("%s: length %d, got %d" % (path, len(recorded), len(actual)))
            return diffs
        for i, (rec, act) in enumerate(zip(recorded, actual)):
            diffs.extend(ordered_equal(rec, act, f"{path}[{i}]"))
        return diffs
    if isinstance(recorded, str) and WILDCARD in recorded:
        if not wildcard_match(recorded, actual):
            diffs.append("%s: expected %r, got %r (wildcard)" % (path, recorded, actual))
        return diffs
    if recorded != actual:
        diffs.append("%s: expected %r, got %r" % (path, recorded, actual))
    return diffs


def load_case(case_path: Path) -> dict:
    """Read one corpus case: request, recorded status, headers and body."""
    case = tomllib.loads(case_path.read_text(encoding="utf-8"))
    body_path = case_path.with_suffix(".body")
    raw = body_path.read_text(encoding="utf-8") if body_path.exists() else ""
    try:
        body = json.loads(raw)
    except json.JSONDecodeError:
        body = raw
    return dict(case, body=body, name=case_path.stem)


def check_case(case: dict, status: int, headers, body_text: str) -> list[str]:
    """Compare one live answer against the recording; return differences."""
    diffs: list[str] = []
    recorded = case.get("response", {})
    if status != recorded.get("status"):
        diffs.append("status: expected %s, got %s" % (recorded.get("status"), status))
    header_lut = {k.lower(): v for k, v in headers}
    for name in INTERESTING_HEADERS:
        expected = (recorded.get("headers", {}) or {}).get(name)
        if expected is None:
            continue
        actual = header_lut.get(name)
        if actual is None:
            diffs.append("header %s: missing" % name)
            continue
        if name == "link":
            if pagination_fingerprint(expected) != pagination_fingerprint(actual):
                diffs.append(
                    "header link: pagination expected %s, got %s"
                    % (pagination_fingerprint(expected), pagination_fingerprint(actual))
                )
        elif not wildcard_match(str(expected), str(actual)):
            diffs.append("header %s: expected %r, got %r" % (name, expected, actual))
    try:
        actual_body = json.loads(body_text) if body_text else None
    except json.JSONDecodeError:
        actual_body = body_text
    if isinstance(case["body"], (dict, list)) and isinstance(actual_body, (dict, list)):
        diffs.extend(ordered_equal(case["body"], actual_body))
    elif isinstance(case["body"], str) and isinstance(actual_body, str):
        if not wildcard_match(case["body"], actual_body):
            diffs.append("body: expected %r, got %r" % (case["body"], actual_body))
    else:
        diffs.append(
            "body: recorded %s, live %s"
            % (type(case["body"]).__name__, type(actual_body).__name__)
        )
    return diffs


def request_case(case: dict, url: str, token: str, timeout: float = 10.0):
    """Send the recorded request once and return (status, headers, body)."""
    req_spec = case.get("request", {})
    target = url.rstrip("/") + req_spec.get("path", "")
    headers = {"Authorization": "Bearer %s" % token}
    for key, value in (req_spec.get("headers") or {}).items():
        if key.lower() == "authorization":
            continue
        headers[key] = value
    request = urllib.request.Request(target, headers=headers, method=req_spec.get("method", "GET"))
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return response.status, response.headers.items(), response.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as error:
        return error.code, error.headers.items(), error.read().decode("utf-8", "replace")


LISTING_PATHS = (
    "/api/v1/courses",
    "/api/v1/accounts/:account_id/courses",
)


def is_strict_release_case(case: dict) -> bool:
    request = case.get("request", {})
    return request.get("method", "GET") == "GET" and request.get("path") == "/api/v1/courses"


def is_listing_case(case: dict) -> bool:
    """True when the case is one of the read-only listing workflows.

    The benchmark measures one representative listing; these are the cases
    the gate covers. Path parameters are compared positionally.
    """
    path = case.get("request", {}).get("path", "")
    if case.get("request", {}).get("method", "GET") != "GET":
        return False
    if path in ("/api/v1/courses", "/api/v1/accounts/6/courses"):
        return True
    segments = path.split("/")
    if len(segments) >= 3 and segments[1:3] == ["api", "v1"]:
        tail = segments[3:]
        return len(tail) == 3 and tail[2] == "assignments" and tail[1].isdigit()
    return False


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--case", type=Path, help="one corpus case .toml")
    source.add_argument("--cases", type=Path, help="a corpus case directory")
    parser.add_argument("--listings", action="store_true",
                        help="with --cases: check the listing cases only")
    parser.add_argument("--url", required=True, help="the port's base URL")
    parser.add_argument("--token", required=True, help="the replay bearer token")
    parser.add_argument("--timeout", type=float, default=10.0)
    parser.add_argument("--out", type=Path, help="write a JSON verdict file")
    parser.add_argument("--strict-release", action="store_true",
                        help="require exactly GET /api/v1/courses and a live Rails URL/token; fail closed")
    parser.add_argument("--rails-url", help="Rails staging base URL (strict release only)")
    parser.add_argument("--rails-token", help="Rails staging bearer token (strict release only)")
    args = parser.parse_args(argv)

    if args.strict_release:
        if not args.rails_url or not args.rails_token:
            parser.error("--strict-release requires --rails-url and --rails-token; Rails evidence is unavailable")
        if args.case:
            paths = [args.case]
        else:
            paths = sorted(args.cases.glob("*.toml"))
        paths = [p for p in paths if p.exists() and
                 load_case(p).get("request", {}).get("method", "GET") == "GET" and
                 load_case(p).get("request", {}).get("path") == "/api/v1/courses"]
        if len(paths) != 1:
            parser.error("--strict-release requires exactly one recorded GET /api/v1/courses case")
        case = load_case(paths[0])
        release_verdicts = []
        for label, url, token in (("Rust", args.url, args.token),
                                  ("Rails", args.rails_url, args.rails_token)):
            try:
                status, headers, body = request_case(case, url, token, args.timeout)
            except Exception as error:
                print("%s evidence unavailable: %s" % (label, error), file=sys.stderr)
                return 3
            diffs = check_case(case, status, headers, body)
            print("%s %s" % (label, "EQUIVALENT" if not diffs else "DIFFERS"))
            release_verdicts.append({"backend": label, "case": case["name"],
                                     "equivalent": not diffs, "differences": diffs[:12]})
            for diff in diffs[:6]:
                print("    " + diff)
            if diffs:
                if args.out:
                    args.out.parent.mkdir(parents=True, exist_ok=True)
                    args.out.write_text(json.dumps({"mode": "strict_release", "verdicts": release_verdicts}, indent=2) + "\n", encoding="utf-8")
                return 2
        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps({"mode": "strict_release", "verdicts": release_verdicts}, indent=2) + "\n", encoding="utf-8")
        return 0

    paths = []
    if args.case:
        paths = [args.case]
    elif args.listings:
        paths = sorted(
            p for p in args.cases.glob("*.toml")
            if is_listing_case(load_case(p))
        )
    else:
        paths = sorted(args.cases.glob("*.toml"))

    verdicts = []
    failures = 0
    for path in paths:
        try:
            case = load_case(path)
        except (OSError, tomllib.TOMLDecodeError) as error:
            print("case %s unreadable: %s" % (path.name, error), file=sys.stderr)
            return 3
        status, headers, body = request_case(case, args.url, args.token, args.timeout)
        diffs = check_case(case, status, headers, body)
        verdict = {
            "case": case["name"],
            "method": case["request"].get("method"),
            "path": case["request"].get("path"),
            "equivalent": not diffs,
            "differences": diffs[:12],
            "checked_utc": None,
        }
        verdicts.append(verdict)
        state = "EQUIVALENT" if not diffs else "DIFFERS"
        print("%-52s %s%s" % (case["name"], state,
                              " (%d differences)" % len(diffs) if diffs else ""))
        for diff in diffs[:6]:
            print("    %s" % diff)
        failures += 1 if diffs else 0

    summary = {
        "source": "recorded Canvas corpus (source-derived, not live-verified)",
        "checked": len(verdicts),
        "equivalent": sum(1 for v in verdicts if v["equivalent"]),
        "differs": failures,
        "verdicts": verdicts,
    }
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
        print("wrote %s" % args.out)
    print("equivalence: %d/%d equivalent" % (summary["equivalent"], summary["checked"]))
    return 2 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
