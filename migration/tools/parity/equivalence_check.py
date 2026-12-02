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
  same order, with the same object fields and values; and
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
import os
import re
import sys
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import urlsplit

WILDCARD = "[..]"

# Headers whose meaning the corpus records but whose exact value is
# process-specific. The recorded value carries the `[..]` wildcard where it
# does; content-type and link are compared structurally (below).
INTERESTING_HEADERS = ("content-type", "link", "x-canvas-user-id")

# The strict release gate compares the exact candidate against a live Rails
# staging instance. Before either is contacted the gate checks the supplied
# inputs offline: the endpoint has to be there and has to look like a
# non-production instance, and the candidate has to be the process this job
# built. These checks refuse on what they can prove. What they cannot prove
# -- that an unknown private host is not a production Rails -- is the
# protected environment owner's attestation, and the live comparison is what
# proves the actor and the data behind the endpoint are the pinned ones.

# The hosts Canvas' production runs on. A strict release gate that compared
# the candidate against production would publish production data in its
# artifact, so the known production hosts are refused outright.
PRODUCTION_HOSTS = ("instructure.com", "canvaslms.com")

# The owner approves exactly one non-production host for the Rails
# comparison and names it in the protected environment. The endpoint has to
# be that host, over HTTPS. One approved name is stronger than a denylist
# of known production hosts: a staging host nobody named is not a host the
# owner approved.
RAILS_STAGING_HOST_ENV = "RAILS_STAGING_HOST"

# A redirect is refused. A 30x would hand the bearer token to a host the
# owner never approved.
REDIRECT_STATUSES = (301, 302, 303, 307, 308)

# The candidate is the binary this job built, served on loopback. A
# candidate on any other host is not the thing this job built, so the gate
# refuses it rather than reporting on something else.
LOOPBACK_HOSTS = ("127.0.0.1", "localhost", "::1")


class RefuseRedirect(urllib.request.HTTPRedirectHandler):
    """A redirect handler that never follows a redirect.

    `redirect_request` returning None makes urllib raise the redirect as an
    HTTP error instead of replaying the request -- and the bearer token --
    against the location the response named.
    """

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def strict_opener():
    """The opener the strict gate uses: no redirect is ever followed."""
    return urllib.request.build_opener(RefuseRedirect())


def redact(text: str, *secrets: str) -> str:
    """Remove the supplied values from a message before it is printed.

    The endpoint and the credential are the owner's secrets: the gate may
    report that they are missing or unusable, never what they are.
    """
    for secret in secrets:
        if secret:
            text = text.replace(secret, "[redacted]")
    return text


def host_of(url: str) -> str:
    """The hostname of a URL, lowercased, without the port."""
    try:
        parts = urlsplit(url.strip())
    except ValueError:
        return ""
    return (parts.hostname or "").lower()


def is_production_host(host: str) -> bool:
    """True when the host is one of the known production Canvas hosts."""
    for production in PRODUCTION_HOSTS:
        if host == production or host.endswith("." + production):
            return True
    return False


def approved_host_refusal(approved_host: str) -> str | None:
    """Why the owner-approved host is unusable; None means ok."""
    if not approved_host or not approved_host.strip():
        return ("no owner-approved Rails staging host was supplied "
                "(%s)" % RAILS_STAGING_HOST_ENV)
    host = approved_host.strip().lower().rstrip(".")
    if not host:
        return ("no owner-approved Rails staging host was supplied "
                "(%s)" % RAILS_STAGING_HOST_ENV)
    if any(bad in host for bad in ("://", "/", ":", "*", " ", "\t")):
        return ("the owner-approved Rails staging host must be one bare "
                "hostname")
    return None


def rails_input_refusal(url: str, token: str, approved_host: str) -> str | None:
    """Why the supplied Rails staging inputs must not be used; None means ok.

    The check is offline and narrow. It proves that an endpoint and a
    credential were supplied, that the endpoint is HTTPS, that it names
    exactly the host the owner approved, and that it is not a known
    production host. It cannot prove what the instance behind that host
    runs -- that is the owner's attestation, and the live comparison is
    what proves the actor and the data behind it are the pinned ones.
    """
    refusal = approved_host_refusal(approved_host)
    if refusal:
        return refusal
    if not url or not url.strip():
        return "no Rails staging endpoint was supplied"
    if not token or not token.strip():
        return "no Rails staging credential was supplied"
    if any(character.isspace() for character in token):
        return "the Rails credential must be one bearer token without whitespace"
    try:
        parts = urlsplit(url.strip())
    except ValueError:
        return "the Rails staging endpoint is not a URL"
    if parts.scheme != "https":
        return "the Rails staging endpoint must use HTTPS"
    if not parts.netloc:
        return "the Rails staging endpoint has no host"
    if parts.username or parts.password:
        return "the Rails staging endpoint must not carry credentials in the URL"
    if parts.query or parts.fragment:
        return "the Rails staging endpoint must be a base URL without a query or fragment"
    host = host_of(url)
    if not host:
        return "the Rails staging endpoint has no host"
    if host != approved_host.strip().lower().rstrip("."):
        return ("the Rails staging endpoint does not name the owner-approved "
                "host")
    if is_production_host(host):
        return (
            "the Rails staging endpoint names a known production host; "
            "strict release evidence must not come from production"
        )
    return None


def candidate_input_refusal(url: str, token: str) -> str | None:
    """Why the candidate the gate compares must not be used; None means ok."""
    if not url or not url.strip():
        return "no candidate endpoint was supplied"
    if not token or not token.strip():
        return "no candidate credential was supplied"
    try:
        parts = urlsplit(url.strip())
    except ValueError:
        return "the candidate endpoint is not a URL"
    if parts.scheme not in ("http", "https"):
        return "the candidate endpoint must be an http or https URL"
    host = host_of(url)
    if host not in LOOPBACK_HOSTS:
        return (
            "the candidate must be the process this job built, on loopback; "
            "the supplied candidate endpoint is not loopback"
        )
    return None


def strict_request_case(case: dict, url: str, token: str, timeout: float = 10.0):
    """The recorded request once, through an opener that refuses redirects.

    This is the strict gate's own request: it differs from the diagnostic
    one only in the opener, so the bearer token can never be replayed
    against a location the Rails instance named.
    """
    req_spec = case.get("request", {})
    target = url.rstrip("/") + req_spec.get("path", "")
    headers = {"Authorization": "Bearer %s" % token}
    for key, value in (req_spec.get("headers") or {}).items():
        if key.lower() == "authorization":
            continue
        headers[key] = value
    request = urllib.request.Request(target, headers=headers,
                                     method=req_spec.get("method", "GET"))
    opener = strict_opener()
    try:
        with opener.open(request, timeout=timeout) as response:
            return (response.status, response.headers.items(),
                    response.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as error:
        return (error.code, error.headers.items(),
                error.read().decode("utf-8", "replace"))


def absolute_url_path(value: str) -> str | None:
    """The path and query of an absolute URL, or None when it is not one.

    A server reports its OWN address in the absolute URLs it returns. The
    candidate and the Rails instance it is compared against are on
    different hosts -- a container and a runner, or a staging host and
    whatever is next to it -- and they report different addresses for the
    same resource. That is not a behavioural difference.

    The corpus wildcards the PORT in the one absolute URL it carries
    (`http://127.0.0.1:[..]/feeds/calendars/...`), for exactly this
    reason: the recording's own port was not a fact about Canvas.
    """
    for scheme in ("http://", "https://"):
        if value.startswith(scheme):
            without_scheme = value[len(scheme):]
            slash = without_scheme.find("/")
            return without_scheme[slash:] if slash >= 0 else ""
    return None


def wildcard_match(recorded: str, actual: str) -> bool:
    """True when `actual` equals `recorded`, honouring `[..]` wildcards.

    `[..]` matches any run of characters, including none. A recording with
    no wildcard must match exactly.

    Two absolute URLs are compared by their path and query, so that the
    address a server reports about itself is not compared.
    """
    recorded_path = absolute_url_path(recorded)
    actual_path = absolute_url_path(actual)
    if recorded_path is not None and actual_path is not None:
        return wildcard_match(recorded_path, actual_path)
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


def ordered_equal(recorded, actual, path: str = "$") -> list[str]:
    """Compare JSON fields and values, preserving array (not object) order."""
    diffs: list[str] = []
    if isinstance(recorded, dict) and isinstance(actual, dict):
        missing = sorted(recorded.keys() - actual.keys())
        extra = sorted(actual.keys() - recorded.keys())
        if missing or extra:
            diffs.append(f"{path}: missing fields {missing}, extra fields {extra}")
        for key in recorded:
            if key in actual:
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
    if isinstance(recorded, bool) != isinstance(actual, bool) or recorded != actual:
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


def strict_release_verdicts(case: dict, backends, timeout: float = 10.0,
                             request=strict_request_case) -> list[dict]:
    """The live verdict of every backend, and every backend is requested.

    Both backends are contacted before any verdict is reported, so a run
    that fails on the candidate still carries the Rails evidence, and a
    backend that cannot be reached is reported as unavailable: the
    recording is never used as an answer in its place.

    The comparison stays exact -- it sees the whole answer -- but the
    verdict carries only what may be published: the backend, the case, the
    status, the number of differences and a categorical result. No header,
    body, actor id, endpoint or credential leaves this function.
    """
    verdicts = []
    for label, url, token in backends:
        entry = {
            "backend": label,
            "case": case["name"],
            "status": None,
            "mismatches": None,
            "result": "unavailable",
        }
        try:
            status, headers, body = request(case, url, token, timeout)
        except Exception:  # noqa: BLE001 - no evidence is no evidence
            verdicts.append(entry)
            continue
        if status in REDIRECT_STATUSES:
            # The answer is a redirect. The gate does not follow it, and it
            # does not report where it pointed.
            entry["status"] = status
            entry["result"] = "redirect_refused"
            verdicts.append(entry)
            continue
        diffs = check_case(case, status, headers, body)
        entry["status"] = status
        entry["mismatches"] = len(diffs)
        entry["result"] = "equivalent" if not diffs else "mismatch"
        verdicts.append(entry)
    return verdicts


def main(argv=None, request=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    # The corpus case is not needed by the offline preflight, so the group
    # is enforced below rather than by argparse.
    source = parser.add_mutually_exclusive_group()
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
    parser.add_argument("--strict-preflight", action="store_true",
                        help="check the strict release inputs offline; no request is sent")
    parser.add_argument("--rails-url", help="Rails staging base URL (strict release only)")
    parser.add_argument("--rails-token", help="Rails staging bearer token (strict release only)")
    args = parser.parse_args(argv)

    # The endpoint and the credential come from the protected environment.
    # They are read from the environment when they are not passed on the
    # command line, so a secret does not have to sit in the process table.
    rails_url = args.rails_url or os.environ.get("RAILS_BASE_URL", "")
    rails_token = args.rails_token or os.environ.get("RAILS_TOKEN", "")
    approved_host = os.environ.get(RAILS_STAGING_HOST_ENV, "")

    if args.strict_preflight:
        refusal = (candidate_input_refusal(args.url, args.token)
                   or rails_input_refusal(rails_url, rails_token, approved_host))
        if refusal:
            parser.error("strict release preflight failed: %s" % refusal)
        print("strict release preflight: the candidate and the Rails staging "
              "inputs are supplied and usable")
        return 0

    if not args.case and not args.cases:
        parser.error("one of --case or --cases is required")

    if args.strict_release:
        refusal = (candidate_input_refusal(args.url, args.token)
                   or rails_input_refusal(rails_url, rails_token, approved_host))
        if refusal:
            parser.error("strict release inputs rejected: %s" % refusal)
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
        release_verdicts = strict_release_verdicts(
            case,
            (("Rust", args.url, args.token), ("Rails", rails_url, rails_token)),
            args.timeout,
            request=request or strict_request_case,
        )
        # Only publishable facts leave this block: the backend, the case,
        # the status, the number of differences and a categorical result.
        # The comparison behind it was exact; its detail stays inside.
        for entry in release_verdicts:
            print("%s %s status=%s mismatches=%s result=%s" % (
                entry["backend"], entry["case"], entry["status"],
                entry["mismatches"], entry["result"]))
        report = {
            "mode": "strict_release",
            # The answers below are live responses. The recording is the
            # contract they are compared against, never a stand-in answer.
            "evidence": "live_responses_only",
            "recorded_body_used_as_answer": False,
            "verdicts": release_verdicts,
        }
        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        if any(entry["result"] in ("unavailable", "redirect_refused")
               for entry in release_verdicts):
            return 3
        return 2 if any(entry["result"] == "mismatch"
                        for entry in release_verdicts) else 0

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
        status, headers, body = (request or request_case)(case, args.url, args.token, args.timeout)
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
