#!/usr/bin/env python3
"""Compare the Rust candidate and a live Rails oracle against the recorded case.

The recorded Canvas corpus is the project's behavioural spec. The
diagnostic lane (`equivalence_check.py`) compares one live answer against that
recording; the strict release lane (`equivalence_check.py --strict-release`)
compares two live answers -- the candidate this job built and an owner's
Rails staging instance -- against the recording, and refuses to run unless
the Rails endpoint is HTTPS on the one host the protected environment
approves.

This tool is the third thing, and it exists because the strict release lane
cannot be pointed at a disposable oracle:

* `--strict-release` demands an HTTPS endpoint on an owner-approved host and
  a credential from the `performance-staging` environment. A throwaway Canvas
  booted inside one job answers HTTP on a docker network and mints its own
  token in the container, so it can satisfy neither requirement, and asking
  for the owner's protected environment to host a disposable database would
  put seeded rows on the owner's staging instance. The strict lane is the
  owner's release gate and it stays exactly as it is.
* This lane has its own, narrower preflight. It checks offline that the
  oracle endpoint is loopback or docker-local (a private address, or a
  dotless container name on this job's own network), that it is not a known
  production host, that the URL carries no credentials and no query, and
  that a credential was supplied at all. It cannot prove what the instance
  behind that endpoint runs -- and it does not have to: the oracle is booted
  by this same job, from the pinned Canvas source, and seeded from the same
  committed fixture the candidate is seeded from.
* After the preflight the comparison is the strict lane's comparison: both
  backends are requested, every answer is compared against the recording,
  and the two answers are compared with each other. The comparison semantics
  are `equivalence_check.py`'s, not a second notion of equivalence.

What it proves: that the candidate and a live Canvas answer the recorded
request the same way, and that both answer it the way the recording says.

What it does NOT prove:

* that the recording still describes a production Canvas. The oracle is a
  disposable instance of the pinned source, seeded from the recorded
  fixture; it is not production and it proves nothing about production.
* that the candidate is safe to release. That is the owner's strict release
  lane, with the owner's own staging instance and the owner's own approval.
* anything about the routes the corpus does not cover. One recorded case is
  one workflow.

It fails closed. A skipped, unrun, empty or fallback answer is never a
pass: a backend that cannot be reached is reported as unavailable, and the
lane exits non-zero. The recording is the contract the answers are compared
against, never a stand-in answer.

Nothing secret leaves this tool: no token, no endpoint and no response body
is printed or archived. A difference is reported as a field path and a
count.

Usage:
    oracle_equivalence.py --case rust/app-cases/http/courses-get-courses.toml \
        --url http://127.0.0.1:8099 --token "$STAR_REPLAY_TOKEN" \
        --oracle-url http://canvas-oracle --oracle-token "$ORACLE_TOKEN" \
        --out perf/oracle-equivalence.json

    # the offline preflight alone: no request is sent
    oracle_equivalence.py --preflight --url http://127.0.0.1:8099 \
        --token "$STAR_REPLAY_TOKEN" --oracle-url http://canvas-oracle \
        --oracle-token "$ORACLE_TOKEN"
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path
from urllib.parse import urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parent))

import equivalence_check as eq  # noqa: E402

# The hosts Canvas' production runs on. A lane that compared against
# production would publish production data in its artifact, so the known
# production hosts are refused outright.
PRODUCTION_HOSTS = eq.PRODUCTION_HOSTS

# The hosts a disposable oracle may be reached on: the loopback of the job
# itself, or a private address on this job's own docker network.
LOOPBACK_HOSTS = eq.LOOPBACK_HOSTS

# The candidate is the binary this job built, served on loopback.
CANDIDATE_LOOPBACK_HOSTS = eq.LOOPBACK_HOSTS


class OracleInputRefused(Exception):
    """Why the oracle inputs must not be used."""


def host_of(url: str) -> str:
    return eq.host_of(url)


def is_private_host(host: str) -> bool:
    """True when the host is a private address or a dotless container name.

    A dotless name is what a container is called on a docker network
    (`canvas-oracle`); a name with a dot is a public DNS name and is not
    accepted here.
    """
    if not host:
        return False
    if "." not in host:
        return True
    parts = host.split(".")
    try:
        octets = [int(part) for part in parts]
    except ValueError:
        return False
    if len(octets) != 4:
        return False
    if octets[0] == 10:
        return True
    if octets[0] == 192 and octets[1] == 168:
        return True
    if octets[0] == 172 and 16 <= octets[1] <= 31:
        return True
    return False


def oracle_input_refusal(url: str, token: str) -> str | None:
    """Why the supplied oracle inputs must not be used; None means ok.

    The check is offline and narrow. It proves that an endpoint and a
    credential were supplied, that the endpoint speaks http, that it names
    a loopback or docker-local host, that it is not a known production host,
    and that the URL carries no credential of its own. It cannot prove what
    the instance behind that endpoint runs: that instance was booted by this
    same job, from the pinned source, and the live comparison is what proves
    the actor and the data behind it are the seeded ones.
    """
    if not url or not url.strip():
        return "no oracle endpoint was supplied"
    if not token or not token.strip():
        return "no oracle credential was supplied"
    if any(character.isspace() for character in token):
        return "the oracle credential must be one bearer token without whitespace"
    try:
        parts = urlsplit(url.strip())
    except ValueError:
        return "the oracle endpoint is not a URL"
    if parts.scheme not in ("http", "https"):
        return "the oracle endpoint must be an http or https URL"
    if not parts.netloc:
        return "the oracle endpoint has no host"
    if parts.username or parts.password:
        return "the oracle endpoint must not carry credentials in the URL"
    if parts.query or parts.fragment:
        return "the oracle endpoint must be a base URL without a query or fragment"
    host = host_of(url)
    if not host:
        return "the oracle endpoint has no host"
    if any(host == bad or host.endswith("." + bad) for bad in PRODUCTION_HOSTS):
        return "the oracle endpoint names a known production host"
    if host in LOOPBACK_HOSTS or is_private_host(host):
        return None
    return ("the oracle endpoint must be loopback or docker-local; the "
            "supplied host is neither")


def candidate_input_refusal(url: str, token: str) -> str | None:
    """Why the candidate the lane compares must not be used.

    The same rule the strict release lane uses: the candidate is the process
    this job built, so it has to be on loopback.
    """
    return eq.candidate_input_refusal(url, token)


def redact_differences(differences: list[str]) -> list[str]:
    """Field paths and counts only: a difference message may quote a value.

    A difference that names a value would put a course field, an actor id or
    a timestamp into the artifact this lane writes. The path is what a
    reader needs; the value stays inside the comparison.
    """
    out: list[str] = []
    for difference in differences:
        path, _, detail = difference.partition(": ")
        if detail.startswith("missing fields") or detail.startswith("extra fields"):
            out.append("%s: %s" % (path, detail))
        elif detail.startswith("length "):
            out.append("%s: %s" % (path, detail))
        else:
            out.append("%s: different" % path)
    return out


def parse_body(body_text: str):
    """The parsed body, or None when the answer carried no JSON."""
    if not body_text:
        return None
    try:
        return json.loads(body_text)
    except json.JSONDecodeError:
        return body_text


def normalise_absolute_urls(value):
    """Replace every absolute URL in a body with its path and query.

    A server reports its OWN address in the absolute URLs it returns. Two
    servers on different hosts -- the disposable oracle in a container and
    the candidate on the runner -- report different addresses for the same
    resource, and that is not a behavioural difference. The corpus
    wildcards the port in the one absolute URL it carries, for the same
    reason.
    """
    if isinstance(value, str):
        if value.startswith("http://") or value.startswith("https://"):
            without_scheme = value.split("://", 1)[1]
            slash = without_scheme.find("/")
            return without_scheme[slash:] if slash >= 0 else ""
        return value
    if isinstance(value, list):
        return [normalise_absolute_urls(item) for item in value]
    if isinstance(value, dict):
        return {key: normalise_absolute_urls(item) for key, item in value.items()}
    return value


def compare_answers(left, right) -> list[str]:
    """Compare two live answers with the corpus' own comparison semantics.

    `left` and `right` are `(status, headers, body_text)`. The comparison is
    `equivalence_check.check_case`, run with the left answer standing in for
    the recording: the same status rule, the same meaningful headers, the
    same ordered body comparison. There is no second notion of equivalence
    in this file.
    """
    left_status, left_headers, left_body = left
    right_status, right_headers, right_body = right
    # The pseudo-recording carries the headers the way a recorded case does
    # (a mapping), and the live answer carries them the way an HTTP
    # response does (the pairs it carried). The comparison reads both the
    # way equivalence_check does.
    headers = {key.lower(): value for key, value in left_headers}
    pseudo = {
        "request": {"method": "GET", "path": "/api/v1/courses"},
        "response": {"status": left_status, "headers": headers},
        "body": normalise_absolute_urls(parse_body(left_body)),
    }
    return eq.check_case(
        pseudo,
        right_status,
        right_headers,
        json.dumps(normalise_absolute_urls(parse_body(right_body))),
    )


def backend_verdicts(case: dict, backends, timeout: float = 30.0,
                     request=None) -> tuple[list[dict], dict]:
    """The verdict of every backend against the recording, and the live pair.

    Both backends are requested before any verdict is reported, so a run
    that fails on the candidate still carries the oracle's evidence, and a
    backend that cannot be reached is reported as unavailable: the recording
    is never used as an answer in its place.
    """
    request = request or eq.request_case
    verdicts: list[dict] = []
    answers: dict[str, tuple] = {}
    for label, url, token in backends:
        entry = {
            "backend": label,
            "case": case["name"],
            "status": None,
            "mismatches": None,
            "result": "unavailable",
            "differences": [],
        }
        try:
            status, headers, body = request(case, url, token, timeout)
        except Exception:  # noqa: BLE001 - no evidence is no evidence
            verdicts.append(entry)
            continue
        answers[label] = (status, headers, body)
        if status in eq.REDIRECT_STATUSES:
            entry["status"] = status
            entry["result"] = "redirect_refused"
            verdicts.append(entry)
            continue
        differences = eq.check_case(case, status, headers, body)
        entry["status"] = status
        entry["mismatches"] = len(differences)
        entry["differences"] = redact_differences(differences)
        entry["result"] = "equivalent" if not differences else "mismatch"
        verdicts.append(entry)

    # The two live answers against each other. This is the comparison the
    # recording cannot make: it proves the candidate and the oracle answer
    # the same request the same way, not only that each matches a recording.
    pair = {
        "backend": "Rust-vs-Rails",
        "case": case["name"],
        "status": None,
        "mismatches": None,
        "result": "unavailable",
        "differences": [],
    }
    labels = list(answers)
    if len(labels) == 2:
        left = answers[labels[0]]
        right = answers[labels[1]]
        differences = compare_answers(left, right)
        pair["status"] = left[0]
        pair["mismatches"] = len(differences)
        pair["differences"] = redact_differences(differences)
        pair["result"] = "equivalent" if not differences else "mismatch"
    verdicts.append(pair)
    return verdicts, answers


def main(argv=None, request=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--case", type=Path, help="one recorded corpus case")
    parser.add_argument("--url", required=True, help="the candidate's base URL")
    parser.add_argument("--token", required=True, help="the candidate's bearer token")
    parser.add_argument("--oracle-url", help="the disposable Rails oracle's base URL")
    parser.add_argument("--oracle-token", help="the oracle's bearer token")
    parser.add_argument("--oracle-token-file", type=Path,
                        help="read the oracle's bearer token from this file "
                             "(mode 0600); it keeps the credential out of the "
                             "process table and out of the log")
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--out", type=Path, help="write the JSON verdict file")
    parser.add_argument("--preflight", action="store_true",
                        help="check the inputs offline; no request is sent")
    args = parser.parse_args(argv)

    oracle_url = args.oracle_url or os.environ.get("ORACLE_BASE_URL", "")
    oracle_token = args.oracle_token or os.environ.get("ORACLE_TOKEN", "")
    if args.oracle_token_file:
        # The file keeps the credential out of the process table and out of
        # the command line the CI echoes into its log.
        try:
            oracle_token = args.oracle_token_file.read_text(encoding="utf-8").strip()
        except OSError as error:
            print("oracle equivalence preflight failed: the oracle credential "
                  "file could not be read (%s)" % error.__class__.__name__,
                  file=sys.stderr)
            return 3

    refusal = (candidate_input_refusal(args.url, args.token)
               or oracle_input_refusal(oracle_url, oracle_token))
    if refusal:
        # A refusal is not a mismatch: it means the lane never compared
        # anything, so it exits with the code the evidence-missing cases
        # use. Nothing about the inputs is printed.
        print("oracle equivalence preflight failed: %s" % refusal, file=sys.stderr)
        return 3

    if args.preflight:
        print("oracle equivalence preflight: the candidate and the disposable "
              "oracle inputs are supplied and usable")
        return 0

    if not args.case:
        parser.error("--case is required")
    case = eq.load_case(args.case)

    verdicts, _answers = backend_verdicts(
        case,
        (("Rust", args.url, args.token), ("Rails", oracle_url, oracle_token)),
        args.timeout,
        request=request,
    )

    for entry in verdicts:
        print("%s %s status=%s mismatches=%s result=%s" % (
            entry["backend"], entry["case"], entry["status"],
            entry["mismatches"], entry["result"]))
        for difference in entry["differences"][:6]:
            print("    %s" % difference)

    report = {
        "mode": "oracle_equivalence",
        # The answers below are live responses. The recording is the
        # contract they are compared against, never a stand-in answer.
        "evidence": "live_responses_only",
        "recorded_body_used_as_answer": False,
        "case": case["name"],
        "verdicts": verdicts,
    }
    unavailable = [entry for entry in verdicts
                   if entry["result"] in ("unavailable", "redirect_refused")]
    mismatched = [entry for entry in verdicts if entry["result"] == "mismatch"]
    report["result"] = ("equivalent" if not unavailable and not mismatched
                        else ("unavailable" if unavailable else "mismatch"))

    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print("wrote %s" % args.out)

    if unavailable:
        return 3
    return 2 if mismatched else 0


if __name__ == "__main__":
    sys.exit(main())
