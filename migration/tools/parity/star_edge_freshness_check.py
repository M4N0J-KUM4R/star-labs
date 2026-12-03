#!/usr/bin/env python3
"""Prove the freshness guard: a stale or revoked permission goes to Rails.

The port's PostgreSQL is a separate copy of the Rails database. There is
no replication and no watermark, so the copy over-grants: an enrollment
the source revoked is still an enrollment in the copy, and the read-only
listing still hands out the course the source of truth took away.

The guard is a rule the edge middleware applies before it dispatches: it
reads the generation row of the scope and decides. A row that is absent,
failed, unreadable or older than the bound is decided for Rails, and the
request never reaches the port's read model. The decision is a new rule,
not a retry: the request was never handed to Rust in the first place.

This check starts the real binary against two real PostgreSQL databases
— the port's own copy and the source it mirrors — and drives real
requests. It proves, run by run:

* **A missing generation** — the request reaches Rails, and the port's
  read model was not consulted.
* **A fresh generation** — the request reaches Rust, and Rails was not
  consulted.
* **A stale read model** — the permission is revoked *at the source*, the
  refresh is not run, the bound lapses, and the request still reaches
  Rails. This is the owner's requirement and the centre of the check:
  the port's copy is knowingly out of date, and the guard is what stops
  it from answering.
* **A failed refresh** — the generation is marked failed, and the request
  reaches Rails.
* **The rollback with Rust stopped** — the staging front edge (nginx)
  with the pilot pair enabled, star-http stopped, and the shipped
  rollback script run as shipped: the same URL reaches Rails while
  star-http is still down.

What it does not prove: that the refresh covers every table the port
reads (the copy is only as fresh as the producer), that the port's
answers match Canvas (the corpus replay proves that), that the exposure
window is zero (a permission revoked at the source can still be honoured
for up to one refresh interval plus the bound), or that the nginx front
edge enforces freshness — nginx cannot read a database, so the freshness
posture is the in-binary edge and the two edges are alternatives, never
both.

Every proof ends in PASS, FAIL or BLOCKED, and the run exits non-zero
unless every proof passed. A blocked proof is never a pass: a run that
could not prove the guard must not look like a run that did.

Usage (the real binary, as in CI):
    STAR_REPLAY_TOKEN=... STAR_EDGE_FRESHNESS_DISPOSABLE=1 \
    star_edge_freshness_check.py --binary target/release/star-http \
        --port-database-url ... --source-database-url ...
"""
from __future__ import annotations

import argparse
import contextlib
import dataclasses
import http.server
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

# The sibling module ships the front edge's rendering, its binary start
# and its rollback driving. Importing it keeps one implementation of
# those three things: a second one would drift from the first, and the
# first is the one the staging rehearsal runs.
_PARITY_DIR = Path(__file__).resolve().parent
if str(_PARITY_DIR) not in sys.path:
    sys.path.insert(0, str(_PARITY_DIR))

import star_edge_check as front  # noqa: E402

try:
    import psycopg
except ImportError:  # pragma: no cover - the check reports, it does not crash
    psycopg = None  # type: ignore[assignment]


# The verdicts the contract names. Every one of them but `fresh` means
# the same thing to the edge: the request is decided for Rails.
VERDICT_FRESH = "fresh"
VERDICT_STALE = "stale"
VERDICT_MISSING = "missing"
VERDICT_UNVERIFIABLE = "unverifiable"
VERDICT_REFRESH_FAILED = "refresh_failed"

NON_FRESH_VERDICTS = frozenset(
    {VERDICT_STALE, VERDICT_MISSING, VERDICT_UNVERIFIABLE, VERDICT_REFRESH_FAILED}
)

# The response header that names the backend that answered.
BACKEND_HEADER = "x-star-edge-backend"
# The response header that names the freshness verdict. The contract
# puts it in the pilot postures only.
FRESHNESS_HEADER = "x-star-edge-freshness"

# The pilot pair the check drives: the read-only listing.
LISTING_PATH = "/api/v1/courses"
PILOT_PAIR = f"GET {LISTING_PATH}"

# The environment variables the contract names for the freshness rule.
SCOPE_ENV = "STAR_EDGE_FRESHNESS_SCOPE"
BOUND_ENV = "STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS"
FRESHNESS_ENV_VARS = (SCOPE_ENV, BOUND_ENV)

# The scope the check works in when the operator names none. It is the
# contract's default, so the shipped configuration is what is proved.
DEFAULT_SCOPE = "default"

# The bound the check uses when the operator names none: the contract's
# default. A check that shortened it would prove a configuration nobody
# runs, and one that lengthened it would make the check wait.
DEFAULT_MAX_AGE_SECONDS = 30

# How many refreshes the check times to measure how long a refresh takes.
# The exposure window is built on the SLOWEST refresh, so one sample is
# not a measurement of the worst case -- it is one sample of it.
DEFAULT_REFRESH_SAMPLES = 12

# The refresh interval the pilot assumes when the operator names none:
# the refresh runs at least as often as the bound lapses, so the window
# is the bound rather than the interval. It is an ASSUMPTION -- what the
# operator schedules -- and the check states it next to the measured
# numbers instead of hiding it.
DEFAULT_REFRESH_INTERVAL_SECONDS = 30

# How finely the check watches the copy while a revocation is on its way
# to it. This is the resolution of the measured revocation delay: the
# moment the copy lets the grant go is somewhere inside one poll.
POLL_INTERVAL_SECONDS = 0.05

# The acknowledgement the operator gives before the check may mutate a
# database, and the markers a database name must carry to look
# disposable.
DISPOSABLE_ACK_ENV = "STAR_EDGE_FRESHNESS_DISPOSABLE"
DISPOSABLE_NAME_MARKERS = (
    "disposable",
    "freshness",
    "replay",
    "scratch",
    "throwaway",
    "test",
)

# The summary line the refresh prints: one line, counts and names only.
# `skipped` is how many rows of the source the port could not hold; it
# carries no grant, so it is reported rather than treated as a failure.
REFRESH_SUMMARY = re.compile(
    r"^scope=(?P<scope>\S+)\s+generation=(?P<generation>\d+)\s+"
    r"rows=(?P<rows>\d+)\s+removed=(?P<removed>\d+)\s+"
    r"skipped=(?P<skipped>\d+)\s+"
    r"source_id=(?P<source_id>\S+)$"
)

# The redaction patterns. A DSN, a URL with credentials, a bearer token
# and an assigned secret are all things the check must never print.
_DSN_RE = re.compile(
    r"(?i)\b(?:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|redis|amqps?)://\S+"
)
_USERINFO_RE = re.compile(r"(?i)\b[a-z][a-z0-9+.\-]*://[^\s/@]+:[^\s/@]+@\S+")
_BEARER_RE = re.compile(r"(?i)\b(bearer\s+)[A-Za-z0-9._~+/=\-]+")
_ASSIGNED_SECRET_RE = re.compile(
    r"(?i)\b([A-Za-z0-9_]*(?:secret|token|password|passwd|pwd)[A-Za-z0-9_]*\s*[=:]\s*)\S+"
)


# ---------------------------------------------------------------------------
# The verdicts, the assertions and the report — pure, and unit tested
# ---------------------------------------------------------------------------


def classify_verdict(row: dict | None, bound_seconds: int) -> str:
    """The verdict the contract names for one generation row.

    The order is the contract's: an absent row is `missing`, a row whose
    state is not `ok` is `refresh_failed`, a row older than the bound is
    `stale`, and a row whose age cannot be read is `unverifiable`. Every
    one of them is not fresh, and not fresh means the request is decided
    for Rails.

    The state is compared exactly, as the contract words it, so a state
    the producer never writes cannot be read as a fresh one.
    """
    if row is None:
        return VERDICT_MISSING
    if row.get("state") != "ok":
        return VERDICT_REFRESH_FAILED
    age = row.get("age_seconds")
    if age is None:
        return VERDICT_UNVERIFIABLE
    return VERDICT_STALE if age > bound_seconds else VERDICT_FRESH


@dataclasses.dataclass(frozen=True)
class Answer:
    """One HTTP answer, reduced to what a routing proof needs.

    The body is kept because the proof needs to tell the port's answer
    from the stand-in Rails' answer, and it is never printed: only its
    shape is reported.
    """

    status: int
    headers: dict[str, str]
    body: str
    upstream_hits_before: int
    upstream_hits_after: int

    def __post_init__(self) -> None:
        """Lowercase the header names, once, on the way in.

        HTTP header names are case-insensitive and the backends write
        them lowercased. Normalising here means a lookup cannot miss a
        header because of the case it was written in.
        """
        object.__setattr__(
            self,
            "headers",
            {str(key).lower(): str(value) for key, value in self.headers.items()},
        )

    def header(self, name: str) -> str | None:
        """One header, case-insensitively, or None when it is absent."""
        return self.headers.get(name.lower())

    def backend(self) -> str | None:
        """The backend the edge stamped on the answer, if it stamped one."""
        return self.header(BACKEND_HEADER)

    def freshness(self) -> str | None:
        """The freshness verdict the edge stamped on the answer."""
        return self.header(FRESHNESS_HEADER)

    def upstream_answered(self) -> bool:
        """Whether the stand-in Rails answered this request."""
        return self.header(front.MARKER_HEADER.lower()) == front.MARKER_VALUE

    def body_shape(self) -> str:
        """The shape of the body: `array`, `object`, `scalar` or `unparseable`."""
        try:
            parsed = json.loads(self.body)
        except ValueError:
            return "unparseable"
        if isinstance(parsed, list):
            return "array"
        if isinstance(parsed, dict):
            return "object"
        return "scalar"

    def listing_length(self) -> int | None:
        """How many records the body lists, or None when it is not a list."""
        try:
            parsed = json.loads(self.body)
        except ValueError:
            return None
        return len(parsed) if isinstance(parsed, list) else None


@dataclasses.dataclass(frozen=True)
class Finding:
    """What one request-level assertion found.

    `observable` is False when the answer could not express the verdict
    at all — the pilot posture carried no freshness stamp — which is a
    blocked proof and not a failed one: the interface cannot express the
    proof, and a blocked proof is never a pass.
    """

    reasons: tuple[str, ...] = ()
    observable: bool = True

    @property
    def ok(self) -> bool:
        """Whether the assertion held."""
        return not self.reasons


@dataclasses.dataclass(frozen=True)
class Proof:
    """One proof's verdict and the evidence behind it.

    The verdict is PASS, FAIL or BLOCKED. BLOCKED means the interface
    could not express the proof at all — the binary carries no freshness
    stamp, the refresh does not run, the database has no generation
    table — and it is never a pass.
    """

    name: str
    verdict: str
    detail: str


PASS = "PASS"
FAIL = "FAIL"
BLOCKED = "BLOCKED"

EXIT_OK = 0
EXIT_FAILED = 1
EXIT_BLOCKED = 2


def serving_backend(answer: Answer) -> str:
    """Which backend actually served the answer.

    The edge's `x-star-edge-backend` stamp names the upstream NGINX
    chose, not the backend that answered: the front edge sends the
    enabled pair to the port on purpose, and the port then hands the
    request on. So the stamp alone can name the wrong backend.

    What shows who answered is the stand-in Rails' own hit count and the
    body it returns: it was consulted exactly once, and it answered with
    its own body.
    """
    hits = answer.upstream_hits_after - answer.upstream_hits_before
    if answer.upstream_answered():
        return (f"rails -- the stand-in answered ({hits:+d} hit), the body "
                f"was a {answer.body_shape()}")
    return (f"the port -- the stand-in Rails did not answer ({hits:+d} "
            f"hit), the body was a {answer.body_shape()}")


def answered_by_rails(answer: Answer) -> list[str]:
    """Why the answer is not an answer the stand-in Rails gave.

    An empty list means the routing held. The rules are strict on
    purpose: an answer with no backend stamp is not a pass, because a
    proof that cannot tell which backend answered has proved nothing.
    """
    reasons: list[str] = []
    backend = answer.backend()
    if backend is None:
        reasons.append("the answer carries no backend stamp")
    elif backend != "canvas":
        reasons.append(f"the answer was stamped for the {backend!r} backend, not canvas")
    if not answer.upstream_answered():
        reasons.append("the stand-in Rails did not answer")
    if answer.upstream_hits_after != answer.upstream_hits_before + 1:
        reasons.append(
            "the stand-in Rails was not consulted exactly once "
            f"({answer.upstream_hits_after - answer.upstream_hits_before:+d})"
        )
    if answer.body_shape() != "object":
        reasons.append(f"the body is a {answer.body_shape()}, not the stand-in's object")
    return reasons


def answered_by_rails_through_the_edge(answer: Answer) -> list[str]:
    """Why the answer is not an answer the stand-in Rails gave.

    In the FRONT-EDGE topology the backend header names NGINX's routing,
    not the port's decision: the shipped configuration stamps the upstream
    it sent the request to, and it sent the enabled pair to the port ON
    PURPOSE. So the header reads `rust` even when the port then handed
    the request to Rails.

    What shows the port handed it on is its own FRESHNESS VERDICT -- the
    gate decided the pair for Rails -- together with the stand-in Rails
    having answered, exactly once, with the stand-in's body.
    """
    reasons: list[str] = []
    verdict = answer.header(FRESHNESS_HEADER)
    if verdict in (None, "fresh"):
        reasons.append(
            f"the port's freshness verdict was {verdict!r}, not a reason to "
            "send the request to Rails"
        )
    if not answer.upstream_answered():
        reasons.append("the stand-in Rails did not answer")
    if answer.upstream_hits_after != answer.upstream_hits_before + 1:
        reasons.append(
            "the stand-in Rails was not consulted exactly once "
            f"({answer.upstream_hits_after - answer.upstream_hits_before:+d})"
        )
    if answer.body_shape() != "object":
        reasons.append(f"the body is a {answer.body_shape()}, not the stand-in's object")
    return reasons


def answered_by_rust(answer: Answer) -> list[str]:
    """Why the answer is not an answer the port's read model gave.

    The listing is a bare JSON array in Canvas and in the port, so an
    array is what the read model answers with. A request that reaches
    the port and is refused there was still decided for Rust, but it did
    not consult the read model, so it does not pass.
    """
    reasons: list[str] = []
    backend = answer.backend()
    if backend is None:
        reasons.append("the answer carries no backend stamp")
    elif backend != "rust":
        reasons.append(f"the answer was stamped for the {backend!r} backend, not rust")
    if answer.upstream_answered():
        reasons.append("the stand-in Rails answered a request decided for Rust")
    if answer.upstream_hits_after != answer.upstream_hits_before:
        reasons.append(
            "the stand-in Rails was consulted for a request decided for Rust "
            f"({answer.upstream_hits_after - answer.upstream_hits_before:+d})"
        )
    if answer.status != 200:
        reasons.append(f"the port answered with status {answer.status}, not 200")
    if answer.body_shape() != "array":
        reasons.append(f"the body is a {answer.body_shape()}, not the listing's array")
    elif answer.listing_length() == 0:
        # An empty listing is still an answer from the read model, but it
        # says nothing about the permission the listing depends on: the
        # fixture is not seeded.
        reasons.append("the port's listing was empty")
    return reasons


def rails_finding(answer: Answer, expected_verdict: str) -> Finding:
    """The routing and the verdict of one answer decided for Rails."""
    reasons = answered_by_rails(answer)
    verdict = answer.freshness()
    observable = verdict is not None
    if verdict is None:
        reasons.append("the answer carries no freshness stamp")
    elif verdict != expected_verdict:
        reasons.append(f"the freshness verdict is {verdict!r}, not {expected_verdict!r}")
    return Finding(tuple(reasons), observable)


def rust_finding(answer: Answer, expected_verdict: str) -> Finding:
    """The routing and the verdict of one answer decided for Rust."""
    reasons = answered_by_rust(answer)
    verdict = answer.freshness()
    observable = verdict is not None
    if verdict is None:
        reasons.append("the answer carries no freshness stamp")
    elif verdict != expected_verdict:
        reasons.append(f"the freshness verdict is {verdict!r}, not {expected_verdict!r}")
    return Finding(tuple(reasons), observable)


def verdict_of(finding: Finding) -> str:
    """The verdict a finding earns: PASS, FAIL or BLOCKED.

    A finding whose reasons are empty passed. A finding that could not
    observe the verdict at all is blocked, because the interface cannot
    express the proof. Anything else failed.
    """
    if finding.ok:
        return PASS
    if not finding.observable:
        return BLOCKED
    return FAIL


def exit_code(proofs: list[Proof]) -> int:
    """The exit code of a run: zero only when every proof passed.

    A failed proof and a blocked proof both exit non-zero: a run that
    could not prove the guard must never be mistaken for a run that did.
    An empty run exits non-zero as well: it proved nothing at all, and
    it must not look like a run that proved everything.
    """
    if proofs and all(proof.verdict == PASS for proof in proofs):
        return EXIT_OK
    if any(proof.verdict == FAIL for proof in proofs):
        return EXIT_FAILED
    return EXIT_BLOCKED


def redact(text: str, secrets: tuple[str, ...] = ()) -> str:
    """Remove credentials, DSNs and bearer tokens from text bound for a log.

    The check prints statuses, counts, categorical verdicts and field
    names. The paths that could carry something else — the refresh's
    output, a failure message, an error log — are redacted before they
    are printed, so a mistake in one of them cannot leak a credential
    into a CI log.
    """
    out = text
    for secret in sorted((value for value in secrets if value), key=len, reverse=True):
        out = out.replace(secret, "<redacted>")
    out = _DSN_RE.sub("<redacted-dsn>", out)
    out = _USERINFO_RE.sub("<redacted-url>", out)
    out = _BEARER_RE.sub(r"\1<redacted-token>", out)
    out = _ASSIGNED_SECRET_RE.sub(r"\1<redacted>", out)
    return out


def database_name(url: str) -> str:
    """The database a URL names, without the host, the role or the password."""
    return url.rstrip("/").rsplit("/", 1)[-1]


def same_database(first: str, second: str) -> bool:
    """Whether two URLs name the same database.

    The port's copy and the source it mirrors must be two databases. One
    database would make the whole guard vacuous: a copy of itself is
    never stale.
    """
    return first.rstrip("/") == second.rstrip("/")


def disposable_refusal(
    url: str, environ: dict[str, str] | None = None
) -> str | None:
    """Why the check must not run against this database, or None when it may.

    The check revokes a permission at the source, marks a generation
    failed and waits out a bound: it mutates both databases. It runs
    therefore only against databases that look disposable — the name
    says so — and only when the operator says so as well. The URL is
    never echoed: it carries credentials, and so does a query string,
    which libpq would read as a redirect to another host.
    """
    env = os.environ if environ is None else environ
    if not url:
        return "no database URL was given"
    if "?" in url or "#" in url:
        return (
            "the database URL carries a query string or a fragment; libpq "
            "would read it as another host"
        )
    name = database_name(url)
    if not name:
        return "the database URL names no database"
    lowered = name.lower()
    if not any(marker in lowered for marker in DISPOSABLE_NAME_MARKERS):
        return (
            f"the database name {name!r} does not look disposable: one of "
            f"{', '.join(DISPOSABLE_NAME_MARKERS)} must be in it"
        )
    ack = env.get(DISPOSABLE_ACK_ENV, "").strip().lower()
    if ack not in {"1", "true", "yes"}:
        return (
            f"{DISPOSABLE_ACK_ENV} is not set: the database must be "
            "acknowledged disposable"
        )
    return None


def parse_refresh_summary(stdout: str) -> dict | None:
    """The one summary line the refresh prints, or None when it printed none.

    The line carries a scope, a generation, a row count and a source id:
    counts and names, nothing the check has to keep quiet about.
    """
    for line in stdout.splitlines():
        match = REFRESH_SUMMARY.match(line.strip())
        if match:
            return match.groupdict()
    return None


# ---------------------------------------------------------------------------
# The databases, the binary and the requests
# ---------------------------------------------------------------------------


class Database:
    """One throwaway PostgreSQL database, opened for the check.

    Every statement the check runs is one it can undo: it reads the
    generation row, it marks a generation failed, and it revokes an
    enrollment at the source. Nothing else is touched.
    """

    def __init__(self, url: str, label: str) -> None:
        """Open the database and keep the connection for the whole run."""
        self.url = url
        self.label = label
        self.connection = psycopg.connect(url)
        self.connection.autocommit = True

    def close(self) -> None:
        """Close the connection, whatever the database said on the way out."""
        with contextlib.suppress(Exception):
            self.connection.close()

    def has_generation_table(self) -> bool:
        """Whether the database carries the generation table the contract names."""
        with self.connection.cursor() as cur:
            cur.execute("SELECT to_regclass('public.sync_generations') IS NOT NULL")
            row = cur.fetchone()
        return bool(row and row[0])

    def generation(self, scope: str) -> dict | None:
        """The generation row of a scope, with its age on the database's clock.

        The age comes from the database's own `now()`, the same clock the
        binary compares against the bound with, so the check and the port
        cannot disagree because the runner's clock is elsewhere.
        """
        with self.connection.cursor() as cur:
            cur.execute(
                "SELECT scope, generation, state, applied_at, "
                "EXTRACT(EPOCH FROM (now() - applied_at)) AS age_seconds "
                "FROM sync_generations WHERE scope = %s",
                (scope,),
            )
            row = cur.fetchone()
        if row is None:
            return None
        return {
            "scope": row[0],
            "generation": row[1],
            "state": row[2],
            "applied_at": row[3],
            "age_seconds": float(row[4]),
        }

    def delete_generation(self, scope: str) -> None:
        """Remove the scope's generation row, so the scope reads as absent."""
        with self.connection.cursor() as cur:
            cur.execute("DELETE FROM sync_generations WHERE scope = %s", (scope,))

    def mark_generation_failed(self, scope: str) -> bool:
        """Mark the scope's generation failed, and keep it fresh.

        The row is kept fresh on purpose: the verdict is then
        `refresh_failed` because of the state and because of nothing
        else, so the proof does not depend on the order the two
        conditions are read in.
        """
        with self.connection.cursor() as cur:
            cur.execute(
                "UPDATE sync_generations SET state = 'failed', applied_at = now() "
                "WHERE scope = %s",
                (scope,),
            )
            return cur.rowcount > 0

    def expire_generation(self, scope: str, seconds: float) -> bool:
        """Age the scope's generation row past the bound.

        The row is kept and its state stays `ok`: the verdict is then
        `stale` because of its AGE and because of nothing else, so the
        proof does not depend on the order the two conditions are read
        in. This is the difference the edge must notice: a copy that is
        there, and too old to vouch for.
        """
        with self.connection.cursor() as cur:
            cur.execute(
                "UPDATE sync_generations SET applied_at = now() - "
                "make_interval(secs => %s) WHERE scope = %s",
                (float(seconds), scope),
            )
            return cur.rowcount > 0

    def enrollment_states(self, pairs: list[tuple[int, int]]) -> dict:
        """The workflow_state of every enrollment of the given pairs."""
        states: dict[tuple[int, int], str | None] = {}
        with self.connection.cursor() as cur:
            for user_id, course_id in pairs:
                cur.execute(
                    "SELECT workflow_state FROM enrollments "
                    "WHERE user_id = %s AND course_id = %s ORDER BY id",
                    (user_id, course_id),
                )
                rows = cur.fetchall()
                states[(user_id, course_id)] = rows[0][0] if rows else None
        return states

    def active_enrollment_count(self, pairs: list[tuple[int, int]]) -> int:
        """How many of the pairs hold an enrollment that is not deleted."""
        total = 0
        with self.connection.cursor() as cur:
            for user_id, course_id in pairs:
                cur.execute(
                    "SELECT count(*) FROM enrollments "
                    "WHERE user_id = %s AND course_id = %s "
                    "AND workflow_state <> 'deleted'",
                    (user_id, course_id),
                )
                total += int(cur.fetchone()[0])
        return total

    def revoke_enrollments(self, pairs: list[tuple[int, int]]) -> int:
        """Revoke the enrollment of every pair, the way a source revokes one.

        Revoking is deleting the enrollment, not hiding it: the row's
        workflow_state becomes `deleted`, which is what the listing's
        query filters on.
        """
        revoked = 0
        with self.connection.cursor() as cur:
            for user_id, course_id in pairs:
                cur.execute(
                    "UPDATE enrollments SET workflow_state = 'deleted' "
                    "WHERE user_id = %s AND course_id = %s "
                    "AND workflow_state <> 'deleted'",
                    (user_id, course_id),
                )
                revoked += cur.rowcount
        return revoked

    def restore_enrollments(
        self, pairs: list[tuple[int, int]], states: dict
    ) -> list[str]:
        """Put every revoked enrollment back the way the check found it."""
        problems: list[str] = []
        with self.connection.cursor() as cur:
            for user_id, course_id in pairs:
                original = states.get((user_id, course_id))
                if original is None:
                    continue
                cur.execute(
                    "UPDATE enrollments SET workflow_state = %s "
                    "WHERE user_id = %s AND course_id = %s",
                    (original, user_id, course_id),
                )
                if cur.rowcount == 0:
                    problems.append(
                        "an enrollment could not be restored at the source"
                    )
        return problems


class PilotRun:
    """The real star-http binary in the pilot posture.

    `STAR_EDGE_MODE=rails-default` with the one pilot pair enabled, the
    Rails origin pointed at the stand-in, and the freshness scope and
    bound the check chose. The binary connects and migrates before it
    listens, so a run that answers /health has already applied its
    migrations to the port database.
    """

    def __init__(
        self,
        binary: str,
        database_url: str,
        jwt_secret: str,
        origin: str,
        scope: str,
        bound_seconds: int,
        listing_path: str = LISTING_PATH,
    ) -> None:
        """Start the binary in the pilot posture, on a port of its own."""
        env = dict(os.environ)
        env["DATABASE_URL"] = database_url
        env["STAR_JWT_SECRET"] = jwt_secret
        env["STAR_EDGE_MODE"] = "rails-default"
        env["STAR_EDGE_RUST_ROUTES"] = f"GET {listing_path}"
        env["STAR_CANVAS_ORIGIN"] = origin
        env[SCOPE_ENV] = scope
        env[BOUND_ENV] = str(bound_seconds)
        env["STAR_PORT"] = str(front.free_port())
        self.port = env["STAR_PORT"]
        self.url = f"http://127.0.0.1:{self.port}"
        self.process = subprocess.Popen(
            [binary], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )

    def start(self) -> "PilotRun":
        """Wait for the binary to answer its own probe."""
        if not front.wait_for(f"{self.url}/health"):
            raise RuntimeError("star-http did not start in the pilot posture")
        return self

    def stop(self) -> None:
        """Stop the binary and wait for its port to close."""
        self.process.terminate()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=10)
        if not front.wait_for_port_closed(int(self.port)):
            raise RuntimeError("star-http did not stop")


def fetch(
    url: str, headers: dict[str, str] | None = None
) -> tuple[int, dict[str, str], str]:
    """Fetch a URL and return its status, its headers and its body.

    The headers come back lowercased: HTTP header names are
    case-insensitive and the answers write them lowercased.
    """
    request = urllib.request.Request(url, headers=headers or {}, method="GET")
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            return (
                response.status,
                {key.lower(): value for key, value in response.headers.items()},
                response.read().decode("utf-8", "replace"),
            )
    except urllib.error.HTTPError as error:
        return (
            error.code,
            {key.lower(): value for key, value in error.headers.items()},
            error.read().decode("utf-8", "replace"),
        )
    except urllib.error.URLError:
        return 0, {}, ""


def ask(url: str, headers: dict[str, str] | None = None) -> Answer:
    """Ask a URL and record which side answered.

    The stand-in Rails counts its own answers, so the difference between
    the count before and after the request says whether Rails was
    consulted: the evidence that a request decided for Rust never
    reached Rails, and that one decided for Rails did.
    """
    before = front.hits()
    status, response_headers, body = fetch(url, headers)
    return Answer(
        status=status,
        headers=response_headers,
        body=body,
        upstream_hits_before=before,
        upstream_hits_after=front.hits(),
    )


def describe(answer: Answer) -> str:
    """The observable facts of one answer, in words.

    The status, the backend stamp, the freshness stamp, how many times
    the stand-in Rails was consulted and the shape of the body: enough
    to judge a routing proof, and nothing that could carry a credential
    or a payload.
    """
    return (
        f"status {answer.status}, backend {answer.backend()!r}, "
        f"freshness {answer.freshness()!r}, "
        f"upstream_hits "
        f"{answer.upstream_hits_after - answer.upstream_hits_before:+d}, "
        f"body {answer.body_shape()}"
    )


def run_refresh(
    binary: str,
    port_database_url: str,
    source_database_url: str,
    scope: str,
    jwt_secret: str,
    source_id: str | None = None,
) -> tuple[int, str, str, float]:
    """Run the producer: `star-http refresh --source-database-url ...`.

    The refresh is a one-shot mode of the binary: it mirrors the covered
    rows from the source into the port database and advances the
    generation row in the same transaction as the final commit. The
    check reads its summary line and never its rows.

    The fourth value is how long the refresh itself took, measured with
    a clock. It is the number the exposure window is built on, and it is
    NOT the delay from a revocation: the delay also carries the wait for
    the next refresh, which is the operator's interval.
    """
    argv = [
        binary,
        "refresh",
        "--source-database-url",
        source_database_url,
        "--scope",
        scope,
    ]
    if source_id:
        argv += ["--source-id", source_id]
    env = dict(os.environ)
    env["DATABASE_URL"] = port_database_url
    env["STAR_JWT_SECRET"] = jwt_secret
    env[SCOPE_ENV] = scope
    started = time.monotonic()
    completed = subprocess.run(
        argv, env=env, capture_output=True, text=True, timeout=300
    )
    elapsed = time.monotonic() - started
    return completed.returncode, completed.stdout, completed.stderr, elapsed


def measure_refresh_durations(
    binary: str,
    port_database_url: str,
    source_database_url: str,
    scope: str,
    jwt_secret: str,
    source_id: str | None = None,
    samples: int = DEFAULT_REFRESH_SAMPLES,
) -> list[float]:
    """Time the refresh several times, and return how long each one took.

    The exposure window is built on the SLOWEST refresh, so one sample is
    not a measurement of the worst case -- it is one sample of it. The
    durations are taken with a clock and returned as they were measured:
    nothing here is an estimate.

    A refresh that fails raises: a duration taken from a refresh that did
    not complete would be a measurement of the wrong thing.
    """
    durations: list[float] = []
    for _ in range(max(1, samples)):
        code, _stdout, stderr, elapsed = run_refresh(
            binary,
            port_database_url,
            source_database_url,
            scope,
            jwt_secret,
            source_id,
        )
        if code != 0:
            raise RuntimeError(f"a measured refresh failed: {stderr[:200]}")
        durations.append(elapsed)
    return durations


def duration_stats(samples: list[float]) -> dict:
    """The distribution of the measured durations.

    The slowest one is what the exposure window is built on: a refresh
    that takes longer than the others is the one that leaves a
    revocation in the copy for longer.
    """
    if not samples:
        return {}
    ordered = sorted(samples)
    middle = len(ordered) // 2
    if len(ordered) % 2:
        median = ordered[middle]
    else:
        median = (ordered[middle - 1] + ordered[middle]) / 2
    return {
        "samples": len(samples),
        "min": round(ordered[0], 6),
        "median": round(median, 6),
        "max": round(ordered[-1], 6),
        "mean": round(sum(samples) / len(samples), 6),
    }


def exposure_window(
    bound_seconds: float, interval_seconds: float, duration_seconds: float
) -> float:
    """How long a revocation can still be honoured, in seconds.

    A revocation lands at the source and is gone from the copy when the
    next refresh reconciles it: at most `interval + duration` seconds
    later, the interval being what the operator schedules and the
    duration being how long the refresh itself takes.

    The bound CAPS that window rather than adding to it: once the copy is
    older than the bound the edge stops trusting it and answers for
    Rails, so the exposure is the SMALLER of the two. A bound of 30
    seconds and an interval of 30 seconds leave a window of 30 seconds,
    not 60.
    """
    return min(bound_seconds, interval_seconds + duration_seconds)


@contextlib.contextmanager
def without_freshness_variables():
    """Run a block with the freshness variables out of the environment.

    The front edge cannot read a database, so a star-http behind it must
    not carry the freshness configuration: the check would be proving a
    posture that does not exist.
    """
    saved = {name: os.environ.pop(name) for name in FRESHNESS_ENV_VARS if name in os.environ}
    try:
        yield
    finally:
        os.environ.update(saved)


def seeded_enrollments() -> list[tuple[int, int]]:
    """The (user, course) pairs the committed fixture enrolls.

    The check revokes the permission the listing depends on, and it must
    revoke the row the listing actually reads, so the ids come from the
    committed fixture rather than from a guess.
    """
    fixture = _PARITY_DIR / "replay-seed.json"
    if not fixture.is_file():
        return []
    seed = json.loads(fixture.read_text())
    spec = seed.get("enrollments") or {}
    pairs: list[tuple[int, int]] = []
    for row in spec.get("rows") or []:
        user_id = row.get("user_id")
        course_id = row.get("course_id")
        if user_id is not None and course_id is not None:
            pairs.append((int(user_id), int(course_id)))
    return pairs


# ---------------------------------------------------------------------------
# The proofs
# ---------------------------------------------------------------------------


@dataclasses.dataclass
class Context:
    """Everything the proofs share: the binary, the databases, the request."""

    binary: str
    port_database: Database
    source_database: Database
    port_url: str
    token: str | None
    scope: str
    bound_seconds: int
    jwt_secret: str = ""
    source_id: str | None = None
    nginx: str = "/usr/sbin/nginx"
    listing_path: str = LISTING_PATH
    enrollment_pairs: list[tuple[int, int]] = dataclasses.field(default_factory=list)
    refresh_state: str = "not run"
    refresh_summary: dict | None = None
    refresh_seconds: float | None = None
    refresh_samples: list[float] = dataclasses.field(default_factory=list)
    refresh_samples_wanted: int = DEFAULT_REFRESH_SAMPLES
    refresh_interval_seconds: int = DEFAULT_REFRESH_INTERVAL_SECONDS
    revoked_states: dict = dataclasses.field(default_factory=dict)
    revoked_at: float | None = None
    pilot_port: int | None = None
    upstream_port: int | None = None
    pilot: object | None = None

    def request_headers(self) -> dict[str, str]:
        """The headers the listing request carries.

        The port resolves its caller from the access token row the seed
        created, so the request has to present the token the seed hashed.
        """
        if not self.token:
            return {}
        return {"Authorization": f"Bearer {self.token}"}

    def listing_url(self) -> str:
        """The URL of the listing the proofs drive."""
        return f"{self.port_url}{self.listing_path}"

    def secrets(self) -> tuple[str, ...]:
        """The values that must never appear in what the check prints."""
        return tuple(value for value in (self.token, self.jwt_secret) if value)

    def stale_timeout(self) -> float:
        """How long the check waits for the bound to lapse.

        The wait has to outlast the bound, and it has to leave room for a
        loaded machine to be late, or the proof would fail on the
        runner's speed rather than on the guard.
        """
        return max(30.0, float(self.bound_seconds) + 20.0)

    def restore(self) -> list[str]:
        """Undo what the check changed, and report what it could not undo."""
        problems: list[str] = []
        if self.revoked_states:
            problems.extend(
                self.source_database.restore_enrollments(
                    self.enrollment_pairs, self.revoked_states
                )
            )
            # The refresh reconciled the revocation in the PORT's copy as
            # well: the port's enrollment is marked revoked there too. The
            # port's copy is what the next run of the check reads, and a
            # copy that still holds a revoked enrollment would fail the
            # next run for the wrong reason.
            problems.extend(
                self.port_database.restore_enrollments(
                    self.enrollment_pairs, self.revoked_states
                )
            )
            self.revoked_states = {}
        try:
            self.port_database.delete_generation(self.scope)
        except Exception as error:  # noqa: BLE001 - reported, not raised
            problems.append(f"the generation row could not be removed: {error}")
        return problems


def prove_missing_generation_goes_to_rails(ctx: Context) -> Proof:
    """A scope with no generation row is decided for Rails.

    The setup is a scope the port's own database has never heard of: no
    generation row at all. The proof is that the request reaches Rails
    and that the port's read model was not consulted — the port's copy
    is not merely out of date, it has no standing at all, and the edge
    must not answer from it.
    """
    name = "missing-generation-goes-to-rails"
    if not ctx.port_database.has_generation_table():
        return Proof(
            name,
            BLOCKED,
            "the port's database has no sync_generations table: the "
            "generation cannot be absent in the sense the contract means",
        )
    ctx.port_database.delete_generation(ctx.scope)
    row = ctx.port_database.generation(ctx.scope)
    if row is not None:
        return Proof(
            name,
            BLOCKED,
            "the generation row for the scope could not be removed",
        )
    answer = ask(ctx.listing_url(), ctx.request_headers())
    finding = rails_finding(answer, VERDICT_MISSING)
    verdict = verdict_of(finding)
    detail = "; ".join(finding.reasons) if finding.reasons else describe(answer)
    return Proof(name, verdict, detail)


def prove_fresh_generation_goes_to_rust(ctx: Context) -> Proof:
    """A fresh generation is decided for Rust, and Rails is not consulted.

    The setup is the producer: the refresh runs against the source and
    advances the generation row. The proof is that the request then
    reaches the port, that the port serves the listing from its read
    model, and that the stand-in Rails was never asked.
    """
    name = "fresh-generation-goes-to-rust"
    before = ctx.port_database.generation(ctx.scope)
    status, stdout, stderr, refresh_seconds = run_refresh(
        ctx.binary,
        ctx.port_database.url,
        ctx.source_database.url,
        ctx.scope,
        ctx.jwt_secret,
        ctx.source_id,
    )
    summary = parse_refresh_summary(stdout)
    ctx.refresh_state = "ran"
    ctx.refresh_summary = summary
    ctx.refresh_seconds = refresh_seconds
    if status != 0:
        ctx.refresh_state = "failed"
        return Proof(
            name,
            BLOCKED,
            f"the refresh exited {status}: the producer cannot express the "
            "proof. "
            + redact(stderr.strip() or stdout.strip(), ctx.secrets()),
        )
    if summary is None:
        ctx.refresh_state = "no summary"
        return Proof(
            name,
            BLOCKED,
            "the refresh printed no summary line: the producer cannot be "
            "read. " + redact(stdout.strip(), ctx.secrets()),
        )
    row = ctx.port_database.generation(ctx.scope)
    if row is None:
        return Proof(
            name,
            BLOCKED,
            "the refresh advanced no generation row in the port's database",
        )
    if before is not None and row["generation"] <= before["generation"]:
        return Proof(
            name,
            BLOCKED,
            "the refresh did not advance the generation",
        )
    if before is None and row["generation"] < 1:
        return Proof(
            name,
            BLOCKED,
            "the refresh wrote a generation of zero for a scope that had "
            "none: it did not advance anything",
        )
    expected = classify_verdict(row, ctx.bound_seconds)
    if expected != VERDICT_FRESH:
        return Proof(
            name,
            BLOCKED,
            f"the generation row is {expected!r} straight after the refresh, "
            "so a fresh generation cannot be shown",
        )
    answer = ask(ctx.listing_url(), ctx.request_headers())
    finding = rust_finding(answer, VERDICT_FRESH)
    verdict = verdict_of(finding)
    detail = "; ".join(finding.reasons) if finding.reasons else describe(answer)
    return Proof(name, verdict, detail)


def prove_stale_read_model_goes_to_rails(ctx: Context) -> Proof:
    """A stale read model is decided for Rails, even though the port
    would still answer from it.

    This is the owner's requirement and the centre of the check. The
    permission is revoked *at the source*: the enrollment the listing
    depends on is deleted there, and the refresh is deliberately not run.
    The port's copy therefore still holds the revoked enrollment — the
    over-grant is real and is shown to be real — and the bound lapses
    while the copy stays stale. The request must then reach Rails.

    The proof that the copy is stale is separate from the proof that
    the guard held: the copy still holds the enrollment (counted in the
    port's own database), and the answer came from Rails with the
    `stale` verdict. Neither fact alone would do.
    """
    name = "stale-read-model-goes-to-rails"
    if ctx.refresh_state != "ran":
        return Proof(
            name,
            BLOCKED,
            "the refresh never ran, so there is no generation to age out",
        )
    row = ctx.port_database.generation(ctx.scope)
    if row is None:
        return Proof(
            name,
            BLOCKED,
            "the port's database holds no generation row to age out",
        )
    if not ctx.enrollment_pairs:
        return Proof(
            name,
            BLOCKED,
            "the committed fixture names no enrollment to revoke",
        )
    original_states = ctx.source_database.enrollment_states(ctx.enrollment_pairs)
    revoked = ctx.source_database.revoke_enrollments(ctx.enrollment_pairs)
    if revoked == 0:
        return Proof(
            name,
            BLOCKED,
            "the source held no enrollment to revoke: the fixture is not "
            "seeded",
        )
    ctx.revoked_states = original_states
    # The instant the revocation happened at the source. The delay is
    # measured FROM here, not estimated.
    ctx.revoked_at = time.monotonic()
    still_held = ctx.port_database.active_enrollment_count(ctx.enrollment_pairs)
    if still_held == 0:
        return Proof(
            name,
            BLOCKED,
            "the port's copy does not hold the revoked enrollment, so there "
            "is no over-grant for the guard to stop",
        )
    if not wait_until_stale(
        ctx.port_database, ctx.scope, ctx.bound_seconds, ctx.stale_timeout()
    ):
        return Proof(
            name,
            BLOCKED,
            f"the generation did not age past the bound of "
            f"{ctx.bound_seconds}s within the window the check allowed",
        )
    aged = ctx.port_database.generation(ctx.scope)
    expected = classify_verdict(aged, ctx.bound_seconds)
    if expected != VERDICT_STALE:
        return Proof(
            name,
            BLOCKED,
            f"the aged generation row reads as {expected!r}, not stale",
        )
    answer = ask(ctx.listing_url(), ctx.request_headers())
    finding = rails_finding(answer, VERDICT_STALE)
    verdict = verdict_of(finding)
    detail = "; ".join(finding.reasons) if finding.reasons else describe(answer)
    if verdict == PASS:
        detail = (
            f"{detail}; the source revoked {revoked} enrollment(s) and the "
            f"port's copy still holds {still_held}"
        )
    return Proof(name, verdict, detail)


def prove_a_refresh_reconciles_the_revocation_and_the_delay_is_measured(
    ctx: Context,
) -> Proof:
    """A successful refresh removes the revoked grant, and the delay is
    measured rather than estimated.

    The stale proof revoked the enrollment AT THE SOURCE and left the
    port's copy stale. This proof runs the refresh -- and a refresh that
    mirrors rather than copies removes the row the source dropped, so the
    port stops honouring the revoked grant.

    The delay is the wall-clock time from the revocation to the moment
    the port's copy no longer holds it: the time until the next refresh
    finds the revocation, plus the refresh itself. That is the number the
    release decision turns on, and it is measured here, with a clock.
    """
    name = "a-refresh-reconciles-the-revocation-and-the-delay-is-measured"
    if ctx.revoked_at is None:
        return Proof(
            name,
            BLOCKED,
            "nothing was revoked at the source, so there is no revocation "
            "to reconcile",
        )
    if ctx.refresh_state != "ran":
        return Proof(
            name,
            BLOCKED,
            "the refresh never ran, so there is no producer to reconcile "
            "the revocation",
        )

    code, stdout, stderr, refresh_seconds = run_refresh(
        ctx.binary,
        ctx.port_database.url,
        ctx.source_database.url,
        ctx.scope,
        ctx.jwt_secret,
        source_id=ctx.source_id,
    )
    if code != 0:
        return Proof(
            name,
            BLOCKED,
            f"the refresh did not succeed, so the revocation was not "
            f"reconciled: {stderr[:200]}",
        )

    elapsed = time.monotonic() - ctx.revoked_at
    still_held = ctx.port_database.active_enrollment_count(ctx.enrollment_pairs)
    if still_held != 0:
        return Proof(
            name,
            FAIL,
            f"the refresh succeeded and the port's copy still holds "
            f"{still_held} revoked enrollment(s): the copy is not "
            f"reconciled",
        )

    summary = parse_refresh_summary(stdout) or {}
    removed = summary.get("removed")
    skipped = summary.get("skipped")

    # The distribution of the refresh duration. The release decision
    # turns on the SLOWEST refresh, so the check measures several of them
    # instead of quoting one, and publishes what it measured.
    try:
        ctx.refresh_samples = measure_refresh_durations(
            ctx.binary,
            ctx.port_database.url,
            ctx.source_database.url,
            ctx.scope,
            ctx.jwt_secret,
            ctx.source_id,
            ctx.refresh_samples_wanted,
        )
    except Exception as error:  # noqa: BLE001 - reported, not raised
        return Proof(
            name,
            BLOCKED,
            f"the refresh reconciled the revocation, but the durations could "
            f"not be measured: {error}",
        )
    stats = duration_stats(ctx.refresh_samples)
    window_slowest = exposure_window(
        ctx.bound_seconds, ctx.refresh_interval_seconds, stats.get("max", 0.0)
    )
    window_median = exposure_window(
        ctx.bound_seconds, ctx.refresh_interval_seconds, stats.get("median", 0.0)
    )

    detail = (
        f"the refresh reconciled the revoked grant: the port's copy holds no "
        f"active enrollment for it any more. The refresh itself took "
        f"{refresh_seconds:.3f}s. The removal count is {removed!r} and the "
        f"skipped count is {skipped!r}. "
        f"D, the refresh duration, measured over {stats.get('samples')} "
        f"refreshes of this copy: min {stats.get('min', 0.0):.3f}s, median "
        f"{stats.get('median', 0.0):.3f}s, max {stats.get('max', 0.0):.3f}s, "
        f"mean {stats.get('mean', 0.0):.3f}s. With the bound of "
        f"{ctx.bound_seconds}s and the assumed refresh interval of "
        f"{ctx.refresh_interval_seconds}s, the exposure window is "
        f"min({ctx.bound_seconds}, {ctx.refresh_interval_seconds} + "
        f"{stats.get('max', 0.0):.3f}) = {window_slowest:.3f}s on the "
        f"slowest measured refresh and {window_median:.3f}s on the median one. "
        f"The {elapsed:.1f}s since the revocation is NOT a revocation bound: "
        f"it carries the deliberate wait this check makes for the bound to "
        f"lapse, so it measures how long the CHECK waited. The revocation "
        f"delay itself is measured against the schedule in the next proof."
    )
    return Proof(name, PASS, detail)


def prove_the_revocation_delay_is_measured_against_the_schedule(ctx: Context) -> Proof:
    """The revocation delay, measured against the schedule that produces it.

    The owner was right that the earlier number was not a bound. It was
    the time since a revocation the check had already made, plus a
    deliberate wait for the bound to lapse: it measured how long the CHECK
    waited, not how long a copy could still honour a revoked grant.

    This measures the thing the release decision turns on: the wall-clock
    time from the moment the source drops a grant to the moment the port's
    copy stops honouring it, with the producer running on the real
    interval.

    The revocation is placed IMMEDIATELY AFTER a scheduled refresh. That
    is the worst case for this schedule: the producer had just run, so
    the copy could go on honouring the grant for a whole interval. The
    measured delay is therefore the worst case for this schedule, taken
    with a clock, not estimated from the interval.
    """
    name = "the-revocation-delay-is-measured-against-the-schedule"
    if not ctx.enrollment_pairs:
        return Proof(name, BLOCKED, "no enrollment pair was revoked")
    if ctx.refresh_state != "ran":
        return Proof(name, BLOCKED,
                     "the refresh never ran, so there is no producer to measure")
    if not ctx.revoked_states:
        return Proof(name, BLOCKED, "nothing was revoked at the source")

    # Put the source and the copy back in step, so the revocation below
    # starts from a state both of them hold.
    problems = ctx.source_database.restore_enrollments(
        ctx.enrollment_pairs, ctx.revoked_states)
    if problems:
        return Proof(name, BLOCKED,
                     f"the source's enrollments could not be restored: "
                     f"{'; '.join(problems)}")
    code, _stdout, stderr, _seconds = run_refresh(
        ctx.binary, ctx.port_database.url, ctx.source_database.url,
        ctx.scope, ctx.jwt_secret, source_id=ctx.source_id)
    if code != 0:
        return Proof(name, BLOCKED,
                     f"the synchronising refresh failed: {stderr[:200]}")
    held = ctx.port_database.active_enrollment_count(ctx.enrollment_pairs)
    if held != len(ctx.enrollment_pairs):
        return Proof(
            name, BLOCKED,
            f"the copy holds {held} of {len(ctx.enrollment_pairs)} "
            f"enrollment(s) after the synchronising refresh")

    # The producer, on the real interval, in the background.
    stop = threading.Event()
    durations: list[float] = []

    def producer() -> None:
        while not stop.is_set():
            started = time.monotonic()
            refresh_code, _out, _err, elapsed = run_refresh(
                ctx.binary, ctx.port_database.url, ctx.source_database.url,
                ctx.scope, ctx.jwt_secret, source_id=ctx.source_id)
            durations.append(elapsed if refresh_code == 0 else float("nan"))
            stop.wait(max(0.0, ctx.refresh_interval_seconds
                           - (time.monotonic() - started)))

    worker = threading.Thread(target=producer, daemon=True)
    worker.start()
    revoked_at = None
    dropped_at = None
    try:
        # Wait for one refresh to complete: the revocation has to land
        # right after it, which is the worst case for the schedule.
        deadline = time.monotonic() + 120.0
        while not durations and time.monotonic() < deadline:
            time.sleep(0.02)
        if not durations:
            return Proof(name, BLOCKED,
                         "the scheduled producer never completed a refresh")
        revoked = ctx.source_database.revoke_enrollments(ctx.enrollment_pairs)
        if revoked != len(ctx.enrollment_pairs):
            return Proof(
                name, BLOCKED,
                f"the source revoked {revoked} of "
                f"{len(ctx.enrollment_pairs)} enrollment(s)")
        revoked_at = time.monotonic()
        # Now watch the copy, at a fine grain, until it lets the grant go.
        deadline = revoked_at + ctx.refresh_interval_seconds * 3.0 + 30.0
        while time.monotonic() < deadline:
            if ctx.port_database.active_enrollment_count(ctx.enrollment_pairs) == 0:
                dropped_at = time.monotonic()
                break
            time.sleep(POLL_INTERVAL_SECONDS)
    finally:
        stop.set()
        worker.join(timeout=60.0)

    if revoked_at is None or dropped_at is None:
        return Proof(
            name, FAIL,
            f"the copy still honoured the revoked grant "
            f"{time.monotonic() - (revoked_at or time.monotonic()):.1f}s after "
            f"the revocation, which is past the "
            f"{ctx.refresh_interval_seconds}s interval")

    observed = dropped_at - revoked_at
    measured = [value for value in durations if value == value]
    stats = duration_stats(measured)
    return Proof(
        name, PASS,
        f"the revocation was placed immediately after a scheduled refresh, "
        f"which is the worst case for this schedule. Measured: the copy "
        f"stopped honouring the revoked grant {observed:.3f}s after the "
        f"source dropped it, resolved to {POLL_INTERVAL_SECONDS * 1000:.0f}ms "
        f"by the poll. The schedule is one refresh every "
        f"{ctx.refresh_interval_seconds}s and the refresh that followed "
        f"took {measured[-1]:.3f}s, so the delay is the interval plus that "
        f"refresh. Over {stats.get('samples', 0)} scheduled refreshes: min "
        f"{stats.get('min', 0.0):.3f}s, median {stats.get('median', 0.0):.3f}s, "
        f"max {stats.get('max', 0.0):.3f}s, mean {stats.get('mean', 0.0):.3f}s. "
        f"A release bound on this schedule has to be at least the interval "
        f"plus the slowest refresh "
        f"({ctx.refresh_interval_seconds + stats.get('max', 0.0):.3f}s); "
        f"the {observed:.3f}s measured here is one sample of that worst "
        f"case on this fixture, not a production SLA")


def prove_one_topology_proves_the_fallback_and_the_rollback(ctx: Context) -> Proof:
    """ONE deployment proves both properties.

    The owner was right that the six proofs split the two edges: the
    freshness fallback was proven inside the Rust process and the
    rollback-with-Rust-down separately at nginx. Two deployments, two
    topologies, and neither of them showed the whole picture.

    So this proof puts the SHIPPED front edge in front of the PILOT
    instance -- the same star-http, in the pilot posture, with the
    freshness scope and bound the check chose -- and proves both
    properties in that ONE topology:

    * a request whose copy cannot be vouched for reaches RAILS, through
      the edge, because the pilot's freshness gate decides it for Rails
      before the request is dispatched to the port's read model;
    * with star-http stopped, the same enabled pair reaches RAILS
      through the SHIPPED rollback switch, and the edge's own 502 stays
      visible in between.

    The two decisions are not two deciders: nginx decides WHICH UPSTREAM
    owns the pair, and the pilot decides whether the copy it would
    answer from can be vouched for.
    """
    name = "one-topology-proves-the-fallback-and-the-rollback"
    if not ctx.pilot_port or not ctx.upstream_port:
        return Proof(
            name,
            BLOCKED,
            "the check does not know the pilot's and the upstream's ports",
        )
    prefix = Path(tempfile.mkdtemp(prefix="star-edge-one-topology."))
    edge = None
    pilot = None
    try:
        # A pilot of its own, on a scope the port's database has never
        # heard of: there is no generation row for it, so the pilot's
        # probe answers "missing" and the pilot decides the pair for
        # Rails before it touches its own read model. The shared pilot
        # carries the check's own scope, which may hold a live row, and a
        # proof that depends on another proof's bookkeeping is a proof
        # that proves the bookkeeping.
        pilot_scope = f"{ctx.scope}-one-topology"
        pilot = PilotRun(
            ctx.binary,
            ctx.port_database.url,
            ctx.jwt_secret,
            f"http://127.0.0.1:{ctx.upstream_port}",
            pilot_scope,
            ctx.bound_seconds,
            ctx.listing_path,
        ).start()

        edge_port = front.free_port()
        conf = render_front_edge(
            prefix, edge_port, ctx.upstream_port, int(pilot.port)
        )
        allowlist = prefix / "enabled.map"
        allowlist.write_text(f'"~^GET {ctx.listing_path}$" star_edge_rust;\n')
        edge = front.Edge(ctx.nginx, prefix, conf, edge_port)

        answer = ask(f"{edge.url}{ctx.listing_path}", ctx.request_headers())
        reasons = answered_by_rails_through_the_edge(answer)
        if reasons:
            return Proof(
                name,
                FAIL,
                "through the edge, a request whose copy cannot be vouched "
                f"for did not reach Rails: {'; '.join(reasons)}; the answer's "
                f"freshness verdict was {answer.header(FRESHNESS_HEADER)!r} "
                f"and the generation row was "
                f"{ctx.port_database.generation(pilot_scope)!r}",
            )
        fallback = describe(answer)
        fallback_served_by = serving_backend(answer)

        # The EXPIRED generation, through the SAME edge and the SAME pilot.
        # The row is there and it is too old: that is the difference the
        # edge has to notice, and the case the owner asked to be repeated
        # on the deployed edge. The proof names the backend that actually
        # served the request, because the edge's own stamp names the
        # upstream nginx chose and not the one that answered.
        #
        # The pilot's scope holds NO generation row -- that is what the
        # missing case just proved -- so one refresh writes the row and
        # ageing it turns the verdict from fresh into stale. The same
        # scope, the same producer, one field apart.
        code, _stdout, stderr, _seconds = run_refresh(
            ctx.binary,
            ctx.port_database.url,
            ctx.source_database.url,
            pilot_scope,
            ctx.jwt_secret,
            source_id=ctx.source_id,
        )
        if code != 0:
            return Proof(
                name,
                BLOCKED,
                "the refresh that writes the pilot's generation row failed: "
                f"{stderr[:200]}",
            )
        if not ctx.port_database.expire_generation(pilot_scope,
                                                    ctx.bound_seconds + 5.0):
            return Proof(
                name,
                BLOCKED,
                "the pilot's generation row could not be aged past the bound",
            )
        aged = ctx.port_database.generation(pilot_scope)
        verdict = classify_verdict(aged, ctx.bound_seconds)
        if verdict != VERDICT_STALE:
            return Proof(
                name,
                BLOCKED,
                f"the aged generation row reads as {verdict!r}, not "
                f"{VERDICT_STALE!r}",
            )
        answer = ask(f"{edge.url}{ctx.listing_path}", ctx.request_headers())
        reasons = answered_by_rails_through_the_edge(answer)
        if reasons:
            return Proof(
                name,
                FAIL,
                "through the edge, an EXPIRED generation did not reach Rails: "
                f"{'; '.join(reasons)}; {describe(answer)}",
            )
        expired = describe(answer)
        expired_served_by = serving_backend(answer)

        # With the port down, the edge's own 502 proves the pair really was
        # enabled -- a silent answer from Rails would mean the rollback had
        # already happened.
        pilot.stop()
        if front.port_is_open(int(pilot.port)):
            return Proof(
                name,
                BLOCKED,
                "star-http did not stop: the proof needs it to be down",
            )
        dead = ask(f"{edge.url}{ctx.listing_path}", ctx.request_headers())
        if dead.status != 502 or dead.backend() != "rust":
            return Proof(
                name,
                BLOCKED,
                "the enabled pair did not fail with the edge's own 502 while "
                f"star-http was down: {describe(dead)}",
            )

        edge.run_the_shipped_switch()
        answer = ask(f"{edge.url}{ctx.listing_path}", ctx.request_headers())
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            answer = ask(f"{edge.url}{ctx.listing_path}", ctx.request_headers())
            if answer.upstream_answered():
                break
            time.sleep(0.25)
        reasons = answered_by_rails(answer)
        if reasons:
            return Proof(name, FAIL, "; ".join(reasons))
        return Proof(
            name,
            PASS,
            f"the same edge: {fallback}, served by {fallback_served_by}; "
            f"and with an EXPIRED generation -- {expired}, served by "
            f"{expired_served_by}; and with star-http down the shipped "
            f"switch sent the pair to Rails -- {describe(answer)}, served by "
            f"{serving_backend(answer)}",
        )
    except SystemExit as error:
        return Proof(
            name,
            BLOCKED,
            "the shipped front edge configuration drifted from the check: "
            f"{error}",
        )


def prove_failed_refresh_goes_to_rails(ctx: Context) -> Proof:
    """A generation that says the refresh failed is decided for Rails.

    The setup is a generation row whose state is not `ok`: the producer
    told the port it could not mirror the source, and the port must not
    answer from a copy nobody vouches for.
    """
    name = "failed-refresh-goes-to-rails"
    if ctx.refresh_state != "ran":
        return Proof(
            name,
            BLOCKED,
            "the refresh never ran, so there is no generation to fail",
        )
    if not ctx.port_database.mark_generation_failed(ctx.scope):
        return Proof(
            name,
            BLOCKED,
            "the generation row could not be marked failed",
        )
    row = ctx.port_database.generation(ctx.scope)
    expected = classify_verdict(row, ctx.bound_seconds)
    if expected != VERDICT_REFRESH_FAILED:
        return Proof(
            name,
            BLOCKED,
            f"the failed generation row reads as {expected!r}, not "
            "refresh_failed",
        )
    answer = ask(ctx.listing_url(), ctx.request_headers())
    finding = rails_finding(answer, VERDICT_REFRESH_FAILED)
    verdict = verdict_of(finding)
    detail = "; ".join(finding.reasons) if finding.reasons else describe(answer)
    return Proof(name, verdict, detail)


def prove_rollback_with_rust_stopped(ctx: Context) -> Proof:
    """The shipped rollback, driven as shipped, while star-http is down.

    The front edge (infra/star-edge/nginx.conf) is the posture that
    survives star-http being down: nginx answers with Rails unless the
    pair is enabled, and the rollback empties the allowlist and reloads
    the edge — nothing star-http owns. The check renders the shipped
    configuration with its own addresses, enables the pilot pair, stops
    star-http, and runs the shipped rollback script as shipped.

    The freshness guard is not part of this proof and cannot be: nginx
    cannot read a database. The two edges are alternatives, and this is
    the one that answers when the binary cannot.
    """
    name = "rollback-with-rust-stopped-goes-to-rails"
    prefix = Path(tempfile.mkdtemp(prefix="star-edge-freshness."))
    edge = None
    rust = None
    upstream = None
    try:
        upstream_port = front.free_port()
        upstream = http.server.ThreadingHTTPServer(
            ("127.0.0.1", upstream_port), front.MockRails
        )
        threading.Thread(target=upstream.serve_forever, daemon=True).start()

        with without_freshness_variables():
            rust = front.RustRun(
                ctx.binary, ctx.port_database.url, ctx.jwt_secret
            ).start()

        edge_port = front.free_port()
        conf = render_front_edge(prefix, edge_port, upstream_port, int(rust.port))
        allowlist = prefix / "enabled.map"
        allowlist.write_text(f'"~^GET {ctx.listing_path}$" star_edge_rust;\n')
        edge = front.Edge(ctx.nginx, prefix, conf, edge_port)

        rust.stop()
        if front.port_is_open(int(rust.port)):
            return Proof(
                name,
                BLOCKED,
                "star-http did not stop: the proof needs it to be down",
            )

        # With the pair enabled and star-http down, the edge fails with
        # its own 502. That is the evidence the pair was really enabled:
        # a silent answer from Rails here would mean the rollback had
        # already happened.
        dead = ask(f"{edge.url}{ctx.listing_path}", ctx.request_headers())
        if dead.status != 502 or dead.backend() != "rust":
            return Proof(
                name,
                BLOCKED,
                "the enabled pair did not fail with the edge's own 502 while "
                f"star-http was down: {describe(dead)}",
            )

        edge.run_the_shipped_switch()

        # A reload is asynchronous: wait until the pair's answer changes
        # before judging the switch, so the assertion is about the switch
        # and not about worker timing.
        answer = ask(f"{edge.url}{ctx.listing_path}", ctx.request_headers())
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            answer = ask(f"{edge.url}{ctx.listing_path}", ctx.request_headers())
            if answer.upstream_answered():
                break
            time.sleep(0.25)
        reasons = answered_by_rails(answer)
        if front.port_is_open(int(rust.port)):
            reasons.append("star-http was still listening")
        if reasons:
            return Proof(name, FAIL, "; ".join(reasons))
        return Proof(
            name,
            PASS,
            f"{describe(answer)}; star-http stayed down on port {rust.port}",
        )
    except SystemExit as error:
        # render_conf refuses to substitute a literal that has drifted,
        # and a refusal is not a crash: the shipped configuration and the
        # check have drifted apart, and the check cannot be trusted.
        return Proof(
            name,
            BLOCKED,
            "the shipped front edge configuration drifted from the check: "
            f"{error}",
        )
    except Exception as error:  # noqa: BLE001 - the check reports, not crashes
        return Proof(name, BLOCKED, f"the front edge could not be run: {error}")
    finally:
        if edge is not None:
            edge.stop()
        if rust is not None and rust.process.poll() is None:
            rust.process.kill()
            rust.process.wait(timeout=10)
        if upstream is not None:
            upstream.shutdown()
        shutil.rmtree(prefix, ignore_errors=True)


def prove_the_check_restores_what_it_mutated(ctx: Context) -> Proof:
    """The check leaves the two databases the way it found them.

    The check revokes an enrollment at the source and writes generation
    rows in the port's database. Both are undone: the databases are
    disposable, but a check that leaves state behind makes the next run
    prove something else.
    """
    name = "the-check-restores-what-it-mutated"
    problems = ctx.restore()
    if problems:
        return Proof(name, FAIL, "; ".join(problems))
    return Proof(name, PASS, "the revoked enrollment was restored and the generation rows were removed")


def render_front_edge(
    prefix: Path, edge_port: int, upstream_port: int, rust_port: int
) -> Path:
    """The shipped nginx configuration, rendered for this run.

    Every environment-specific directive in the shipped file carries a
    value that appears exactly once, and `render_conf` refuses to
    substitute anything else: a check that silently rendered something
    other than what staging runs proves nothing.
    """
    conf = prefix / "nginx.conf"
    conf.write_text(
        front.render_conf(
            front.SHIPPED_CONF.read_text(),
            {
                "listen 8081;": f"listen {edge_port};",
                "server canvas.internal:3000;": f"server 127.0.0.1:{upstream_port};",
                "server 127.0.0.1:8080;": f"server 127.0.0.1:{rust_port};",
                "include /etc/star-edge/enabled.map;": f"include {prefix}/enabled.map;",
                "pid /run/star-edge/nginx.pid;": f"pid {prefix}/nginx.pid;",
                "error_log /var/log/star-edge/error.log;": f"error_log {prefix}/error.log;",
                "access_log /var/log/star-edge/access.log;": f"access_log {prefix}/access.log;",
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
            front.SHIPPED_CONF,
        )
    )
    return conf


def wait_until_stale(
    database: Database, scope: str, bound_seconds: int, timeout: float
) -> bool:
    """Wait until the generation row is older than the bound.

    The age comes from the database's own clock, the same clock the
    binary compares against the bound with, so the check waits for
    exactly the staleness the port will see.
    """
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        row = database.generation(scope)
        if row is not None and row["age_seconds"] > bound_seconds:
            return True
        time.sleep(0.25)
    return False


# ---------------------------------------------------------------------------
# The run
# ---------------------------------------------------------------------------


def render_report(proofs: list[Proof]) -> str:
    """The report the check prints: one line per proof, then a summary."""
    lines = [
        f"freshness: {proof.verdict}  {proof.name} — {proof.detail}"
        for proof in proofs
    ]
    passed = sum(1 for proof in proofs if proof.verdict == PASS)
    failed = sum(1 for proof in proofs if proof.verdict == FAIL)
    blocked = sum(1 for proof in proofs if proof.verdict == BLOCKED)
    lines.append(f"freshness: {passed} passed, {failed} failed, {blocked} blocked")
    return "\n".join(lines)


def verdict_payload(proofs: list[Proof], code: int, measurements: dict | None = None) -> dict:
    """The verdict file the CI archives: the proofs and the exit code.

    It carries the verdicts, the evidence strings and the measured
    numbers -- and nothing else: no DSN, no token, no response body.
    """
    return {
        "check": "star_edge_freshness",
        "exit_code": code,
        "proofs": [
            {"name": proof.name, "verdict": proof.verdict, "detail": proof.detail}
            for proof in proofs
        ],
        "measurements": measurements or {},
        "summary": {
            "passed": sum(1 for proof in proofs if proof.verdict == PASS),
            "failed": sum(1 for proof in proofs if proof.verdict == FAIL),
            "blocked": sum(1 for proof in proofs if proof.verdict == BLOCKED),
        },
    }


def database_state(database: Database, pairs: list[tuple[int, int]]) -> dict:
    """The relevant state of one database: its generations and enrollments.

    The state is what the CI archives next to the verdict, so a reader
    can see what the two databases held. It carries the database's name
    and its rows, never its URL.
    """
    generations: list[dict] = []
    with database.connection.cursor() as cur:
        cur.execute(
            "SELECT scope, generation, state, applied_at, "
            "EXTRACT(EPOCH FROM (now() - applied_at)) AS age_seconds "
            "FROM sync_generations ORDER BY scope"
        )
        for row in cur.fetchall():
            generations.append(
                {
                    "scope": row[0],
                    "generation": row[1],
                    "state": row[2],
                    "applied_at": str(row[3]),
                    "age_seconds": round(float(row[4]), 3),
                }
            )
        cur.execute(
            "SELECT user_id, course_id, workflow_state FROM enrollments "
            "ORDER BY user_id, course_id, id"
        )
        enrollments = [
            {"user_id": row[0], "course_id": row[1], "workflow_state": row[2]}
            for row in cur.fetchall()
            if not pairs or (row[0], row[1]) in pairs
        ]
    return {
        "database": database_name(database.url),
        "generations": generations,
        "enrollments": enrollments,
    }


def measurement_payload(ctx: Context) -> dict:
    """The measured numbers, the configuration and the window they make.

    The distribution is what the clock measured; the bound and the
    interval are the configuration and the operator's schedule. They are
    published together, so a reader can see which number was measured and
    which one was assumed.
    """
    stats = duration_stats(ctx.refresh_samples)
    return {
        "bound_seconds": ctx.bound_seconds,
        "refresh_interval_seconds": ctx.refresh_interval_seconds,
        "refresh_duration": stats,
        "refresh_samples": [round(value, 6) for value in ctx.refresh_samples],
        "exposure_window_seconds": {
            "on_the_slowest_measured_refresh": round(
                exposure_window(
                    ctx.bound_seconds, ctx.refresh_interval_seconds, stats.get("max", 0.0)
                ),
                6,
            ),
            "on_the_median_measured_refresh": round(
                exposure_window(
                    ctx.bound_seconds,
                    ctx.refresh_interval_seconds,
                    stats.get("median", 0.0),
                ),
                6,
            ),
        },
    }


def write_state_file(path: str, ctx: Context) -> None:
    """Write the two databases' relevant state as JSON.

    The file is written after the check has restored what it mutated, so
    it shows what the databases were left holding.
    """
    payload = {
        "check": "star_edge_freshness",
        "port": database_state(ctx.port_database, ctx.enrollment_pairs),
        "source": database_state(ctx.source_database, ctx.enrollment_pairs),
        # The measured numbers: how long the refresh itself took, and what
        # it removed. The exposure window is built on the first one.
        "refresh_seconds": ctx.refresh_seconds,
        "refresh_summary": ctx.refresh_summary,
        # The measured DISTRIBUTION, the bound and the assumed interval,
        # and the window they make.
        "measurements": measurement_payload(ctx),
    }
    target = Path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n")


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    """The command line: the binary, the two databases and the rule."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--binary", required=True)
    parser.add_argument(
        "--port-database-url",
        required=True,
        help="the port's own database: the copy the read model reads",
    )
    parser.add_argument(
        "--source-database-url",
        required=True,
        help="the source the refresh mirrors: the copy of the Rails data",
    )
    parser.add_argument(
        "--jwt-secret",
        default=None,
        help="the secret the port keys the access-token hash with "
        "(default: the STAR_JWT_SECRET environment variable)",
    )
    parser.add_argument("--scope", default=DEFAULT_SCOPE)
    parser.add_argument(
        "--max-age-seconds", type=int, default=DEFAULT_MAX_AGE_SECONDS
    )
    parser.add_argument(
        "--refresh-samples",
        type=int,
        default=DEFAULT_REFRESH_SAMPLES,
        help="how many refreshes the check times to measure how long a "
        "refresh takes (default: %(default)s)",
    )
    parser.add_argument(
        "--refresh-interval-seconds",
        type=int,
        default=DEFAULT_REFRESH_INTERVAL_SECONDS,
        help="the refresh interval the pilot assumes, in seconds: what the "
        "operator schedules, not something the check measures (default: "
        "%(default)s)",
    )
    parser.add_argument("--source-id", default="edge-freshness-check")
    parser.add_argument(
        "--nginx",
        default="/usr/sbin/nginx",
        help="the nginx binary the front edge runs under",
    )
    parser.add_argument(
        "--verdict-file",
        default=None,
        help="where the verdict is written as JSON, for the CI artifact",
    )
    parser.add_argument(
        "--state-file",
        default=None,
        help="where the two databases' relevant state is written as JSON",
    )
    return parser.parse_args(argv)


def run(args: argparse.Namespace) -> tuple[list[Proof], int, dict]:
    """Run every proof and report what each of them found.

    The third value is the measured numbers: what the clock measured, the
    configuration and the interval the window is built on.
    """
    proofs: list[Proof] = []
    measurements: dict = {}

    refusal = disposable_refusal(args.port_database_url) or disposable_refusal(
        args.source_database_url
    )
    if refusal:
        return (
            [
                Proof(
                    "the-check-may-run",
                    BLOCKED,
                    refusal,
                )
            ],
            EXIT_BLOCKED,
            measurements,
        )
    if same_database(args.port_database_url, args.source_database_url):
        return (
            [
                Proof(
                    "the-check-may-run",
                    BLOCKED,
                    "the port's database and the source must be two different "
                    "databases: a copy of itself is never stale",
                )
            ],
            EXIT_BLOCKED,
            measurements,
        )
    if psycopg is None:
        return (
            [
                Proof(
                    "the-check-may-run",
                    BLOCKED,
                    "psycopg is not installed; the check needs it to read the "
                    "generation row and revoke the enrollment",
                )
            ],
            EXIT_BLOCKED,
            measurements,
        )

    jwt_secret = args.jwt_secret or os.environ.get("STAR_JWT_SECRET", "")
    token = os.environ.get("STAR_REPLAY_TOKEN", "").strip()

    port_database = None
    source_database = None
    upstream = None
    pilot = None
    ctx = None
    try:
        port_database = Database(args.port_database_url, "port")
        source_database = Database(args.source_database_url, "source")
        upstream_port = front.free_port()
        upstream = http.server.ThreadingHTTPServer(
            ("127.0.0.1", upstream_port), front.MockRails
        )
        threading.Thread(target=upstream.serve_forever, daemon=True).start()

        pilot = PilotRun(
            args.binary,
            args.port_database_url,
            jwt_secret,
            f"http://127.0.0.1:{upstream_port}",
            args.scope,
            args.max_age_seconds,
        ).start()

        ctx = Context(
            binary=args.binary,
            port_database=port_database,
            source_database=source_database,
            port_url=pilot.url,
            token=token,
            scope=args.scope,
            bound_seconds=args.max_age_seconds,
            refresh_samples_wanted=args.refresh_samples,
            refresh_interval_seconds=args.refresh_interval_seconds,
            jwt_secret=jwt_secret,
            source_id=args.source_id,
            nginx=args.nginx,
            enrollment_pairs=seeded_enrollments(),
            pilot_port=int(pilot.port),
            upstream_port=upstream_port,
            pilot=pilot,
        )

        proofs.append(prove_missing_generation_goes_to_rails(ctx))
        proofs.append(prove_fresh_generation_goes_to_rust(ctx))
        proofs.append(prove_stale_read_model_goes_to_rails(ctx))
        proofs.append(
            prove_a_refresh_reconciles_the_revocation_and_the_delay_is_measured(ctx)
        )
        proofs.append(
            prove_the_revocation_delay_is_measured_against_the_schedule(ctx)
        )
        proofs.append(prove_failed_refresh_goes_to_rails(ctx))
        proofs.append(prove_rollback_with_rust_stopped(ctx))
        proofs.append(prove_the_check_restores_what_it_mutated(ctx))
        proofs.append(prove_one_topology_proves_the_fallback_and_the_rollback(ctx))
    except Exception as error:  # noqa: BLE001 - the check reports, not crashes
        proofs.append(
            Proof(
                "the-check-may-run",
                BLOCKED,
                f"the check could not run: {error}",
            )
        )
    finally:
        # The restore runs here too: a check that died half way through
        # must not leave a revoked enrollment behind for the next run.
        if ctx is not None:
            with contextlib.suppress(Exception):
                ctx.restore()
            measurements = measurement_payload(ctx)
            if args.state_file:
                with contextlib.suppress(Exception):
                    write_state_file(args.state_file, ctx)
        if pilot is not None:
            with contextlib.suppress(Exception):
                pilot.stop()
        if upstream is not None:
            upstream.shutdown()
        if port_database is not None:
            port_database.close()
        if source_database is not None:
            source_database.close()

    return proofs, exit_code(proofs), measurements


def main(argv: list[str] | None = None) -> int:
    """Run the check, print the verdicts and exit with the run's code."""
    args = parse_args(argv)
    proofs, code, measurements = run(args)
    secrets = tuple(
        value
        for value in (
            os.environ.get("STAR_REPLAY_TOKEN", ""),
            args.jwt_secret or os.environ.get("STAR_JWT_SECRET", ""),
        )
        if value
    )
    report = redact(render_report(proofs), secrets)
    print(report)
    for proof in proofs:
        if proof.verdict != PASS:
            print(
                f"freshness: {proof.verdict.lower()} — {proof.name}: "
                f"{redact(proof.detail, secrets)}",
                file=sys.stderr,
            )
    if args.verdict_file:
        payload = verdict_payload(proofs, code, measurements)
        path = Path(args.verdict_file)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n")
    return code


if __name__ == "__main__":
    sys.exit(main())
