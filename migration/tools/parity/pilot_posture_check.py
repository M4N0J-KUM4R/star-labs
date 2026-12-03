#!/usr/bin/env python3
"""Check the pilot posture BEHIND the shipped edge: the deployment itself.

The owner asked for the deployment gap to be closed: the shipped nginx edge
routes by method and path, and the freshness protection lives inside the
binary. Enabling the edge's allowlist alone therefore proves nothing about
a stale copy — the port would answer from a copy nobody vouched for.

This check stands up the DEPLOYMENT the owner asked for, and proves it run
by run:

* the shipped nginx configuration, rendered the way the front-edge check
  renders it (every substituted literal must appear exactly once in the
  shipped file, or the check refuses to run: a stale check is worse than a
  failing one);
* the REAL binary, started in the posture the SHIPPED UNIT FILE states
  (`infra/star-lms-pilot.service`), not in a posture the check invented;
* the stand-in Rails the edge and the port BOTH name, so "the upstream was
  consulted" is counted, not inferred.

The deployment is a SYSTEMD unit, so `--systemd` starts it the way the
deployment starts it: the shipped unit is rendered with this run's paths,
installed, started by systemd, and the posture is read back out of the
RUNNING PROCESS's own environment (`/proc/<pid>/environ`). A binary the
check starts with a Python-built environment proves the port's behaviour
and not the unit's — and that is exactly how the unquoted
`STAR_EDGE_RUST_ROUTES=GET /api/v1/courses` survived every test: systemd
splits an unquoted assignment at the whitespace, and Python does not.

The proofs:

| the proof | what it asserts |
|---|---|
| `the-deployment-is-the-shipped-posture` | the unit states the pilot posture, and the Rails instance it delegates to is the one the edge's own upstream names |
| `the-running-process-received-the-exact-route-value` | the running process's OWN environment carries the route value whole, in ONE assignment, and no second assignment carries the path |
| `a-fresh-generation-is-served-by-rust` | 200, `x-star-edge-backend: rust`, the upstream consulted 0 times |
| `a-stale-generation-is-served-by-rails` | 200, the upstream consulted exactly once |
| `a-missing-generation-is-served-by-rails` | 200, the upstream consulted exactly once |
| `a-write-on-the-admitted-path-reaches-rails` | a POST reaches the upstream and never the port |
| `a-query-string-stays-on-rails` | `GET /api/v1/courses?per_page=2` is a different pair: it reaches the upstream, query string and all |
| `the-stopped-candidate-fails-with-the-edge-502` | with the port down, the edge's own 502 — never a silent answer from Rails |
| `the-rollback-answers-while-the-candidate-is-stopped` | the SHIPPED rollback script, run while the port is down, sends the same URL to Rails |

Three things this check is careful about:

* **The caller's bearer.** The port forwards the request AS IT CAME IN
  (method, path, query, headers, body), so a delegated request carries the
  caller's own `Authorization` header to Rails. The check seeds the port's
  `access_tokens` row for the actor it uses — hashed the way the port
  hashes it — and the fresh-generation proof is only a pass when the PORT
  answered it (200, an array, the upstream consulted 0 times). A bearer the
  port does not know would be a 401, not a listing.
* **The generation row.** The check writes the row the refresh producer
  writes (scope, generation, state `ok`, applied_at, source_id) and ages
  and removes it to make the stale and the missing case. It writes the row
  directly so that the ROUTING question is isolated from the mirroring
  question; the refresh producer, and the time a refresh takes, are what
  `star_edge_freshness_check.py` measures.
* **The unit's own semantics.** The posture is read out of the unit with
  SYSTEMD's rules, not with Python's: an `Environment=` line holds one
  assignment per whitespace-separated word outside quotes, and a word
  systemd would not read as an assignment REFUSES the unit instead of
  being repaired into one.

The check restores what it mutated: the generation row and the credential
rows it seeded.

Usage (the real binary, as in CI):
    pilot_posture_check.py --binary target/release/star-http \
        --database-url ... --jwt-secret ... --nginx /usr/sbin/nginx

    pilot_posture_check.py --binary target/release/star-http \
        --database-url ... --jwt-secret ... --systemd
"""
from __future__ import annotations

import argparse
import contextlib
import dataclasses
import grp
import hashlib
import hmac
import http.server
import json
import os
import pwd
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

# The sibling module ships the front edge's rendering, its binary start and
# its rollback driving. Importing it keeps one implementation of those
# three things: a second one would drift from the first, and the first is
# the one the staging rehearsal runs.
_PARITY_DIR = Path(__file__).resolve().parent
if str(_PARITY_DIR) not in sys.path:
    sys.path.insert(0, str(_PARITY_DIR))

import star_edge_check as front  # noqa: E402

try:
    import psycopg
except ImportError:  # pragma: no cover - the check reports, it does not crash
    psycopg = None  # type: ignore[assignment]


# The verdicts. A blocked proof is never a pass: a run that could not prove
# the deployment fails the job exactly like a run that disproved it.
PASS = "PASS"
FAIL = "FAIL"
BLOCKED = "BLOCKED"

# The shipped files this check reads. The unit is the source of truth for
# the posture; the edge is the shipped edge; the allowlist is the switch.
REPO_ROOT = Path(__file__).resolve().parents[3]
SHIP_DIR = REPO_ROOT / "infra" / "star-edge"
SHIPPED_CONF = SHIP_DIR / "nginx.conf"
SHIPPED_MAP = SHIP_DIR / "enabled.map"
SHIPPED_SWITCH = SHIP_DIR / "star-edge-rollback.sh"
SHIPPED_UNIT = REPO_ROOT / "infra" / "star-lms-pilot.service"

# The posture the pilot deployment states. The unit must carry exactly
# these, and the check starts the binary with what the unit says.
PILOT_MODE = "rails-default"
PILOT_PAIR = "GET /api/v1/courses"
PILOT_PATH = "/api/v1/courses"
PILOT_ORIGIN = "http://canvas.internal:3000"
PILOT_SCOPE = "default"
PILOT_BOUND_SECONDS = 30

# The variables that make up the posture, and the variables that are
# secrets and therefore never appear in a unit file.
POSTURE_VARS = (
    "STAR_EDGE_MODE",
    "STAR_EDGE_RUST_ROUTES",
    "STAR_CANVAS_ORIGIN",
    "STAR_EDGE_FRESHNESS_SCOPE",
    "STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS",
)
SECRET_VARS = ("DATABASE_URL", "STAR_JWT_SECRET")

# The one variable whose value carries a space, and therefore the one
# whose assignment systemd splits unless the unit quotes it.
ROUTES_VAR = "STAR_EDGE_RUST_ROUTES"

# The id of the developer key the pilot credential is issued under. It is
# not a secret, but the deployment provisions it with the key, so it lives
# in the EnvironmentFile and not in the unit.
PILOT_KEY_VAR = "STAR_EDGE_PILOT_DEVELOPER_KEY_ID"

# The acknowledgement the operator gives before the check may mutate a
# database, and the markers a database name must carry to look disposable.
# The same rule the freshness check follows, for the same reason.
DISPOSABLE_ACK_ENV = "STAR_EDGE_FRESHNESS_DISPOSABLE"
DISPOSABLE_NAME_MARKERS = (
    "disposable",
    "freshness",
    "replay",
    "scratch",
    "throwaway",
    "test",
)

# The columns of every row the check reads and writes, in ONE place each.
# The reader and the restore build their statements from these lists, so the
# two cannot drift apart: a restore that put the columns in a different order
# would write the state into the timestamp and fail to put the row back.
GENERATION_COLUMNS = ("scope", "generation", "state", "applied_at", "source_id")
ACCESS_TOKEN_COLUMNS = (
    "id",
    "user_id",
    "developer_key_id",
    "token",
    "crypted_token",
    "token_hint",
    "purpose",
    "workflow_state",
)
DEVELOPER_KEY_COLUMNS = ("id", "name", "workflow_state", "api_key", "scopes")


def _column_list(columns: tuple[str, ...]) -> str:
    """The column list of an INSERT or a SELECT, from one tuple."""
    return ", ".join(columns)


def _placeholders(columns: tuple[str, ...]) -> str:
    """The placeholders of an INSERT, one per column."""
    return ", ".join(["%s"] * len(columns))

# The response headers that carry the evidence.
BACKEND_HEADER = "x-star-edge-backend"
FRESHNESS_HEADER = "x-star-edge-freshness"

# The upstream's own marker: the stand-in Rails answers with it, so
# "consulted 0 times" is a count and not an inference.
MARKER_HEADER = front.MARKER_HEADER.lower()
MARKER_VALUE = front.MARKER_VALUE

# The actor the check acts as. The port's own listing is enrollment-backed
# for every caller, so the actor is a plain user with one enrollment.
ACTOR_USER_ID = 1
ACTOR_TOKEN_ID = 7
ACTOR_KEY_ID = 1

# The source id the check writes into the generation row. It names the
# check, not a source: the row is a fixture, and says so.
CHECK_SOURCE_ID = "pilot-posture-check"


# ---------------------------------------------------------------------------
# The pure part: the posture, and the rules the proofs assert on
# ---------------------------------------------------------------------------


@dataclasses.dataclass
class Posture:
    """The posture the SHIPPED unit file states."""

    mode: str
    pair: str
    origin: str
    scope: str
    bound_seconds: int
    unit_path: Path

    def path(self) -> str:
        """The path of the enabled pair."""
        return self.pair.split(" ", 1)[1]

    def method(self) -> str:
        """The method of the enabled pair."""
        return self.pair.split(" ", 1)[0]

    def environment(self) -> dict[str, str]:
        """The posture as the environment the binary reads."""
        return {
            "STAR_EDGE_MODE": self.mode,
            "STAR_EDGE_RUST_ROUTES": self.pair,
            "STAR_CANVAS_ORIGIN": self.origin,
            "STAR_EDGE_FRESHNESS_SCOPE": self.scope,
            "STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS": str(self.bound_seconds),
        }


@dataclasses.dataclass
class Proof:
    """One proof and its verdict."""

    name: str
    verdict: str
    detail: str


def systemd_words(value: str) -> list[str]:
    """The words of an `Environment=` value, the way systemd splits them.

    systemd splits the right-hand side of an `Environment=` line at the
    whitespace that is NOT inside quotes, and it strips the quotes from
    what it keeps. So

        STAR_EDGE_RUST_ROUTES=GET /api/v1/courses

    is TWO words — and the second one is not an assignment at all — while

        "STAR_EDGE_RUST_ROUTES=GET /api/v1/courses"

    is ONE word whose value is `GET /api/v1/courses`.

    A Python `split()` reads both the same way, and that is how an
    unquoted route value passed every test that only ever re-parsed the
    unit file in Python.
    """
    words: list[str] = []
    current: list[str] = []
    quote: str | None = None
    for char in value:
        if char == "\\":
            raise ValueError(
                f"the Environment= value {value!r} carries a backslash: "
                "systemd reads escapes inside double quotes and this parser "
                "refuses to guess what they mean"
            )
        if quote is not None:
            if char == quote:
                quote = None
            else:
                current.append(char)
            continue
        if char in "\"'":
            quote = char
            continue
        if char.isspace():
            if current:
                words.append("".join(current))
                current = []
            continue
        current.append(char)
    if quote is not None:
        raise ValueError(
            f"the Environment= value {value!r} opens a quote it never closes"
        )
    if current:
        words.append("".join(current))
    return words


def systemd_assignments(value: str) -> list[tuple[str, str]]:
    """The assignments of one `Environment=` value, as systemd reads them.

    Every word is one `name=value` assignment, and systemd only accepts
    a name made of letters, digits and underscores
    (src/basic/env-util.c, `env_assignment_is_valid`). A word that
    carries no `=` is not an assignment: systemd logs it and IGNORES it,
    and the service then runs with a different environment than the unit
    states.

    This parser REFUSES such a word instead of ignoring it the way
    systemd does: a unit whose posture systemd would read differently is
    a unit this check must not prove.
    """
    assignments: list[tuple[str, str]] = []
    for word in systemd_words(value):
        name, separator, item = word.partition("=")
        if not separator or not name or not _is_systemd_variable_name(name):
            raise ValueError(
                f"the Environment= value {value!r} carries the word {word!r}, "
                "which systemd does not read as a name=value assignment: it "
                "ignores such a word, so the service would run with a "
                "different environment than the unit states"
            )
        assignments.append((name, item))
    return assignments


def _is_systemd_variable_name(name: str) -> bool:
    """Whether systemd accepts `name` as an environment variable name."""
    return all(
        (char.isascii() and char.isalnum()) or char == "_" for char in name
    )


def unit_environment(text: str) -> dict[str, str]:
    """The `Environment=` settings of a unit file, as a mapping.

    Only `Environment=` lines count: the `EnvironmentFile=` line names the
    secrets, and a secret is never in the unit, so nothing else can be.

    The values are read with SYSTEMD's rules, not with Python's: a
    whitespace-separated word that systemd would not read as one
    assignment REFUSES the unit instead of being repaired into one. The
    shipped unit quotes the one value that carries a space, and the
    check proves that the RUNNING process received it whole.
    """
    values: dict[str, str] = {}
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("#") or not stripped.startswith("Environment="):
            continue
        for name, value in systemd_assignments(stripped[len("Environment=") :]):
            values[name] = value
    return values


GUARD_VARIABLE = re.compile(r"\$\$([A-Za-z_][A-Za-z0-9_]*)")


def guard_variables(text: str) -> set[str]:
    """The variables the unit's ExecStartPre guards require.

    A guard reads a variable out of the unit's own environment: the
    `Environment=` assignments plus the `EnvironmentFile=`. A guard that
    names a variable NOTHING provisions refuses the unit at start, so the
    deployment cannot come up at all — which is exactly what happened when
    the pilot key's guard shipped without the file that carries the key's
    id.
    """
    names: set[str] = set()
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped.startswith("ExecStartPre="):
            continue
        names.update(GUARD_VARIABLE.findall(stripped))
    return names


def deployment_environment(
    database_url: str, jwt_secret: str, pilot_key_id: str
) -> dict[str, str]:
    """The environment the deployment's protected file carries.

    The same names the deployment provisions: the two secrets and the id
    of the developer key the pilot credential is issued under. The id is
    not a secret, but it is provisioned with the key, so it belongs here
    rather than in the unit.
    """
    return {
        "DATABASE_URL": database_url,
        "STAR_JWT_SECRET": jwt_secret,
        PILOT_KEY_VAR: pilot_key_id,
    }


def unprovisioned_requirements(unit_text: str, file_values: dict[str, str]) -> list[str]:
    """The variables a guard requires that nothing provisions.

    Empty is the only acceptable answer: a name in it is a variable the
    unit's own guards require and neither the unit nor the protected file
    carries, so systemd refuses the unit at start.
    """
    provided = set(unit_environment(unit_text)) | set(file_values)
    return sorted(name for name in guard_variables(unit_text) if name not in provided)


def posture_from_unit(text: str, unit_path: Path) -> Posture:
    """The posture the unit states, or the reason there is none.

    A unit that states a different posture is not a posture this check may
    prove: the check proves the DEPLOYMENT, so it runs the deployment's
    posture and refuses anything else.
    """
    values = unit_environment(text)
    missing = [name for name in POSTURE_VARS if not values.get(name)]
    if missing:
        raise ValueError(
            f"{unit_path} does not state {', '.join(missing)}: the pilot "
            "posture is incomplete and the check refuses to prove it"
        )
    leaked = [name for name in SECRET_VARS if name in values]
    if leaked:
        raise ValueError(
            f"{unit_path} carries {', '.join(leaked)}: a secret belongs in "
            "the EnvironmentFile, never in the unit"
        )
    try:
        bound = int(values["STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS"])
    except ValueError:
        raise ValueError(
            f"{unit_path} states a bound that is not a number: "
            f"{values['STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS']!r}"
        ) from None
    if bound < 0:
        raise ValueError(f"{unit_path} states a negative bound: {bound}")
    return Posture(
        mode=values["STAR_EDGE_MODE"],
        pair=values["STAR_EDGE_RUST_ROUTES"],
        origin=values["STAR_CANVAS_ORIGIN"],
        scope=values["STAR_EDGE_FRESHNESS_SCOPE"],
        bound_seconds=bound,
        unit_path=unit_path,
    )


def edge_rails_authority(conf_text: str) -> str:
    """The Rails instance the shipped edge's own upstream names.

    The edge routes its default traffic to `star_edge_rails`, and that
    block names the instance. The port must delegate to the SAME instance,
    so the check reads the name out of the shipped file and compares it
    with the unit's origin.
    """
    match = re.search(
        r"upstream\s+star_edge_rails\s*\{[^}]*?server\s+([^;]+);",
        conf_text,
        re.DOTALL,
    )
    if not match:
        raise ValueError(
            "the shipped edge names no star_edge_rails upstream: the check "
            "cannot tell which Rails instance the deployment delegates to"
        )
    return match.group(1).strip()


def origin_authority(url: str) -> str:
    """The `host:port` an origin URL names."""
    without_scheme = url.strip().rstrip("/")
    for scheme in ("http://", "https://"):
        if without_scheme.startswith(scheme):
            without_scheme = without_scheme[len(scheme) :]
            break
    return without_scheme


def hash_token(token: str, secret: str) -> str:
    """The hash the port looks the access token up with.

    `star-auth/src/access_token.rs:40` hashes the token with HMAC-SHA1 and
    the app secret, exactly as Canvas keys `crypted_token`
    (`app/models/access_token.rb:176-180`). The port looks the row up by
    that hash, so the check seeds the row the port will find.
    """
    return hmac.new(
        secret.encode("utf-8"), token.encode("utf-8"), hashlib.sha1
    ).hexdigest()


def database_name(url: str) -> str:
    """The database a URL names, without the credentials."""
    tail = url.rstrip("/").rsplit("/", 1)[-1]
    return tail.split("?", 1)[0]


def disposable_refusal(
    url: str, environ: dict[str, str] | None = None
) -> str | None:
    """Why the check must not run against this database, or None when it may.

    The check writes the generation row, ages it, removes it and seeds the
    port's credential rows. It runs therefore only against a database that
    looks disposable — the name says so — and only when the operator says
    so as well. The URL is never echoed: it carries credentials.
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


def map_entry(pair: str) -> str:
    """The edge's allowlist entry for a pair.

    The edge's key is the method, the path and the query string, so the
    entry is anchored: it admits that one request shape and nothing else.
    """
    method, path = pair.split(" ", 1)
    return f'"~^{method} {path}$" star_edge_rust;\n'


def fetch(
    url: str,
    method: str = "GET",
    headers: dict[str, str] | None = None,
    data: bytes | None = None,
) -> tuple[int, dict[str, str], str]:
    """Fetch a URL and return its status, its headers and its body.

    The header names come back lowercased: HTTP header names are
    case-insensitive and the evidence headers are read in lower case.
    """
    request = urllib.request.Request(
        url, data=data, method=method, headers=headers or {}
    )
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


def body_shape(body: str) -> str:
    """The shape of a body: `array`, `object`, `scalar` or `unparseable`."""
    try:
        parsed = json.loads(body)
    except ValueError:
        return "unparseable"
    if isinstance(parsed, list):
        return "array"
    if isinstance(parsed, dict):
        return "object"
    return "scalar"


def stand_in_path(body: str) -> str | None:
    """The path the stand-in Rails saw, query string included.

    The stand-in answers with its own body and records the request it
    received, so this says what actually reached Rails — the whole query
    string included, which is what "the request is forwarded as it came
    in" means for a caller.
    """
    try:
        parsed = json.loads(body)
    except ValueError:
        return None
    if not isinstance(parsed, dict):
        return None
    path = parsed.get("path")
    return path if isinstance(path, str) else None


# ---------------------------------------------------------------------------
# The port, the edge and the database
# ---------------------------------------------------------------------------


def process_environment(pid: int) -> list[str]:
    """The environment a RUNNING process received, from the process itself.

    `/proc/<pid>/environ` is the environment the kernel handed the
    process at exec time — the deployment's environment, not a re-parse
    of the file the deployment was started from. A re-parse is exactly
    what read an unquoted `Environment=NAME=value with spaces` as one
    value and hid the defect from every test.

    The file is readable by the process's own user, and the service runs
    as the user the check runs as.
    """
    raw = Path(f"/proc/{pid}/environ").read_bytes()
    return [entry.decode("utf-8", "replace") for entry in raw.split(b"\0") if entry]


class PostureRun:
    """The real star-http binary, in the posture the unit states.

    The posture comes from `infra/star-lms-pilot.service` — the file the
    deployment ships — so the proof runs the deployment and not a posture
    the check chose. The only substitution is the Rails origin: the unit
    names the instance the edge names, and the check points both at the
    stand-in, so "the upstream was consulted" is countable.

    This is the binary WITHOUT systemd: the check builds the environment
    itself, so it proves the port's behaviour and not the unit's. The
    systemd-started service (`SystemdService`) is what proves the unit.
    """

    def __init__(
        self,
        binary: str,
        database_url: str,
        jwt_secret: str,
        posture: Posture,
        origin: str,
    ) -> None:
        env = dict(os.environ)
        env["DATABASE_URL"] = database_url
        env["STAR_JWT_SECRET"] = jwt_secret
        # The posture, exactly as the unit states it.
        for name, value in posture.environment().items():
            env[name] = value
        # The stand-in stands in for the instance the unit names.
        env["STAR_CANVAS_ORIGIN"] = origin
        env["STAR_PORT"] = str(front.free_port())
        self.port = env["STAR_PORT"]
        self.url = f"http://127.0.0.1:{self.port}"
        self.process = subprocess.Popen(
            [binary], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )

    def start(self) -> "PostureRun":
        if not front.wait_for(f"{self.url}/health"):
            raise RuntimeError("star-http did not start in the pilot posture")
        return self

    def stop(self) -> None:
        self.process.terminate()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=10)
        if not front.wait_for_port_closed(int(self.port)):
            raise RuntimeError("star-http did not stop")

    def kill(self) -> None:
        """End the process outright, for the cleanup path."""
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait(timeout=10)

    def process_environment(self) -> list[str]:
        """The environment the RUNNING process received."""
        return process_environment(self.process.pid)

    def pid(self) -> int:
        """The PID of the running process."""
        return self.process.pid


class SystemdService:
    """The SHIPPED unit, installed and started by systemd itself.

    The deployment is a systemd unit, so the proof starts it the way the
    deployment starts it: the shipped unit file
    (`infra/star-lms-pilot.service`) is rendered with this run's paths,
    installed, started by systemd, and the posture is read back out of
    the RUNNING PROCESS's own environment.

    A binary the check starts with a Python-built environment proves the
    port's behaviour and NOT the unit: systemd builds the environment,
    and it splits an unquoted `Environment=NAME=value with spaces` at
    the whitespace, so the service would receive `GET` where the unit
    states `GET /api/v1/courses`. Only systemd can be asked what the
    running process received.

    What the runner does not have, and what the check renders:

    * `ExecStart=/usr/local/bin/star-lms` — the release binary this
      check was given, so the unit runs the same build the proofs run;
    * `User=ec2-user` / `Group=ec2-user` — the user the check runs as,
      because the staged account does not exist on the runner;
    * `WorkingDirectory=/home/ec2-user/work/canvas-lms` — the
      repository's own `migration/` directory, which exists;
    * `EnvironmentFile=/etc/star-lms/star-lms.env` — a file the check
      writes in its own prefix, carrying the same two names the
      deployment's protected file carries and nothing else;
    * `Environment=STAR_PORT=8080` — a free port of this run;
    * `Environment=STAR_CANVAS_ORIGIN=http://canvas.internal:3000` —
      the stand-in Rails, so "the upstream was consulted" is countable.

    The route value is NOT rendered: the unit ships it quoted, and the
    proof is that systemd hands the running process that exact value.
    """

    UNIT_NAME = "star-lms-pilot.service"
    SYSTEM_DIR = Path("/etc/systemd/system")

    def __init__(
        self,
        binary: str,
        database_url: str,
        jwt_secret: str,
        posture: Posture,
        origin: str,
        port: int,
        prefix: Path,
        unit_text: str,
        unit_path: Path,
        unquoted: bool = False,
    ) -> None:
        self.binary = binary
        self.database_url = database_url
        self.jwt_secret = jwt_secret
        self.posture = posture
        self.origin = origin
        self.port = str(port)
        self.url = f"http://127.0.0.1:{self.port}"
        self.prefix = prefix
        self.unit_text = unit_text
        self.unit_path = unit_path
        self.unquoted = unquoted
        self.env_file = prefix / "star-lms.env"
        self.rendered = prefix / self.UNIT_NAME
        self.workdir = REPO_ROOT / "migration"
        self.user = pwd.getpwuid(os.getuid()).pw_name
        self.group = grp.getgrgid(os.getgid()).gr_name

    # -- the unit ---------------------------------------------------------

    def render(self) -> str:
        """The SHIPPED unit, rendered with this run's paths.

        The repo's rendering rule, the one the front edge uses: every
        substituted literal must appear exactly once in the shipped
        file, or the check refuses to run. A check that silently
        rendered something other than what staging runs proves nothing.
        """
        try:
            rendered = front.render_conf(
                self.unit_text,
                {
                    "ExecStart=/usr/local/bin/star-lms": (
                        f"ExecStart={self.binary}"
                    ),
                    "User=ec2-user": f"User={self.user}",
                    "Group=ec2-user": f"Group={self.group}",
                    "WorkingDirectory=/home/ec2-user/work/canvas-lms": (
                        f"WorkingDirectory={self.workdir}"
                    ),
                    "EnvironmentFile=/etc/star-lms/star-lms.env": (
                        f"EnvironmentFile={self.env_file}"
                    ),
                    "Environment=STAR_PORT=8080": (
                        f"Environment=STAR_PORT={self.port}"
                    ),
                    "Environment=STAR_CANVAS_ORIGIN=http://canvas.internal:3000": (
                        f"Environment=STAR_CANVAS_ORIGIN={self.origin}"
                    ),
                },
                self.unit_path,
            )
        except SystemExit as error:
            raise RuntimeError(
                f"the shipped unit {self.unit_path} drifted from the check: "
                f"{error}"
            ) from None
        if self.unquoted:
            rendered = self._unquote_the_route_value(rendered)
        return rendered

    def _unquote_the_route_value(self, rendered: str) -> str:
        """The route value as the DEFECTIVE unit stated it.

        The owner found the shipped unit with this one line unquoted, and
        systemd split it. The negative control starts the unit in that
        state to prove that the split really happens: a test that cannot
        fail proves nothing.
        """
        quoted = f'Environment="{ROUTES_VAR}={self.posture.pair}"'
        unquoted = f"Environment={ROUTES_VAR}={self.posture.pair}"
        if rendered.count(quoted) != 1:
            raise RuntimeError(
                f"the rendered unit does not carry {quoted!r} exactly once: "
                "the control cannot reproduce the defect"
            )
        return rendered.replace(quoted, unquoted)

    def write_environment_file(self) -> None:
        """The secrets the unit reads from its EnvironmentFile.

        The unit names the protected file the deployment provisions
        (`/etc/star-lms/star-lms.env`); the runner has no such file, so
        the check writes one with the same names and nothing else.
        The file is disposable and lives in the run's own prefix.

        The pilot key's id is in it too: the unit refuses to start without
        it, so a check that omitted it would prove a deployment that
        cannot come up — and would learn that only from a CI log.
        """
        values = deployment_environment(
            self.database_url, self.jwt_secret, str(ACTOR_KEY_ID)
        )
        self.env_file.write_text(
            "".join(f'{name}="{value}"\n' for name, value in values.items())
        )
        self.env_file.chmod(0o600)

    def check_the_guards_can_be_satisfied(self) -> None:
        """Refuse a unit whose own guards nothing provisions.

        The guards read the unit's environment: the `Environment=`
        assignments and the EnvironmentFile. A guard that names a
        variable neither of them carries refuses the unit at start, so
        the deployment this check is about cannot come up. That is a
        defect in the deployment, and the check refuses to install it
        rather than reporting a start failure nobody can read.
        """
        missing = unprovisioned_requirements(self.unit_text, self.environment_file())
        if missing:
            raise RuntimeError(
                f"the shipped unit {self.unit_path} requires "
                f"{', '.join(missing)} and neither the unit nor the "
                "protected file carries it: systemd would refuse the unit "
                "at start"
            )

    def environment_file(self) -> dict[str, str]:
        """The environment the protected file carries."""
        return deployment_environment(
            self.database_url, self.jwt_secret, str(ACTOR_KEY_ID)
        )

    # -- systemd ----------------------------------------------------------

    def _systemctl(self, *arguments: str, check: bool = True) -> str:
        """Run `systemctl` and return what it said."""
        result = subprocess.run(
            ["sudo", "systemctl", *arguments],
            capture_output=True,
            text=True,
            check=False,
        )
        if check and result.returncode != 0:
            raise RuntimeError(
                f"systemctl {' '.join(arguments)} failed: "
                f"{(result.stderr or result.stdout).strip()}"
            )
        return result.stdout.strip()

    def install(self) -> "SystemdService":
        """Install the rendered unit and let systemd read it."""
        self.check_the_guards_can_be_satisfied()
        self.rendered.write_text(self.render())
        self.write_environment_file()
        subprocess.run(
            [
                "sudo",
                "install",
                "-o",
                "root",
                "-g",
                "root",
                "-m",
                "0644",
                str(self.rendered),
                str(self.SYSTEM_DIR / self.UNIT_NAME),
            ],
            check=True,
            capture_output=True,
            text=True,
        )
        self._systemctl("daemon-reload")
        return self

    def start(self, wait: float = 60.0) -> "SystemdService":
        self._systemctl("start", self.UNIT_NAME)
        if not front.wait_for(f"{self.url}/health", timeout=wait):
            raise RuntimeError(
                f"the unit did not come up: {self._systemctl('status', self.UNIT_NAME, check=False)}"
            )
        return self

    def stop(self) -> None:
        self._systemctl("stop", self.UNIT_NAME, check=False)
        if not front.wait_for_port_closed(int(self.port)):
            raise RuntimeError("the unit did not stop")

    def kill(self) -> None:
        """End the service outright, for the cleanup path."""
        self._systemctl("kill", "--signal=SIGKILL", self.UNIT_NAME, check=False)

    def uninstall(self) -> None:
        """Take the unit back off the runner."""
        subprocess.run(
            ["sudo", "rm", "-f", str(self.SYSTEM_DIR / self.UNIT_NAME)],
            check=False,
            capture_output=True,
            text=True,
        )
        self._systemctl("daemon-reload", check=False)

    # -- what the running service received ---------------------------------

    def main_pid(self) -> int:
        """The PID systemd says the service runs as."""
        value = self._systemctl(
            "show", "--property=MainPID", "--value", self.UNIT_NAME, check=False
        )
        try:
            return int(value or "0")
        except ValueError:
            return 0

    def manager_environment(self) -> str:
        """What systemd's own view of the unit's environment says."""
        return self._systemctl(
            "show", "--property=Environment", "--value", self.UNIT_NAME, check=False
        )

    def process_environment(self) -> list[str]:
        """The environment the RUNNING process received."""
        pid = self.main_pid()
        if pid <= 0:
            raise RuntimeError("the unit has no main process")
        return process_environment(pid)

    def pid(self) -> int:
        """The PID of the running process."""
        return self.main_pid()


class Ledger:
    """The port's own generation table, and the credential rows it seeds.

    The check writes the row the refresh producer writes, ages it, removes
    it, and puts back what it found — so a run that leaves state behind
    makes the next run prove something else.
    """

    def __init__(self, url: str) -> None:
        self.url = url
        self.connection = psycopg.connect(url)
        self.connection.autocommit = True
        self._generation_rows: dict[str, tuple | None] = {}
        self._credential_rows: dict[str, tuple | None] = {}

    def close(self) -> None:
        with contextlib.suppress(Exception):
            self.connection.close()

    def has_generation_table(self) -> bool:
        with self.connection.cursor() as cur:
            cur.execute("SELECT to_regclass('public.sync_generations') IS NOT NULL")
            row = cur.fetchone()
        return bool(row and row[0])

    def generation(self, scope: str) -> tuple | None:
        with self.connection.cursor() as cur:
            cur.execute(
                f"SELECT {_column_list(GENERATION_COLUMNS)} "
                "FROM sync_generations WHERE scope = %s",
                (scope,),
            )
            return cur.fetchone()

    def set_fresh(self, scope: str) -> None:
        """Write the row a successful refresh would have written."""
        self._remember_generation(scope)
        with self.connection.cursor() as cur:
            cur.execute(
                "INSERT INTO sync_generations "
                "(scope, generation, applied_at, state, source_id) "
                "VALUES (%s, 1, now(), 'ok', %s) "
                "ON CONFLICT (scope) DO UPDATE SET "
                "generation = sync_generations.generation + 1, "
                "applied_at = now(), state = 'ok', source_id = EXCLUDED.source_id",
                (scope, CHECK_SOURCE_ID),
            )

    def expire(self, scope: str, seconds: float) -> bool:
        """Age the scope's row past the bound, keeping its state `ok`."""
        with self.connection.cursor() as cur:
            cur.execute(
                "UPDATE sync_generations SET applied_at = now() - "
                "make_interval(secs => %s) WHERE scope = %s",
                (float(seconds), scope),
            )
            return cur.rowcount > 0

    def remove(self, scope: str) -> None:
        """Remove the scope's row, so the scope reads as absent."""
        self._remember_generation(scope)
        with self.connection.cursor() as cur:
            cur.execute("DELETE FROM sync_generations WHERE scope = %s", (scope,))

    def seed_credential(self, token: str, secret: str) -> None:
        """Seed the port's own access-token row for the actor.

        The port forwards the caller's `Authorization` header unchanged, so
        a delegated request carries the caller's bearer to Rails; and the
        port's own listing is answered only for a bearer its own
        `access_tokens` table accepts. The check therefore seeds the row,
        hashed the way the port hashes it.
        """
        with self.connection.cursor() as cur:
            cur.execute(
                f"SELECT {_column_list(ACCESS_TOKEN_COLUMNS)} FROM access_tokens "
                "WHERE id = %s",
                (ACTOR_TOKEN_ID,),
            )
            self._credential_rows["access_tokens"] = cur.fetchone()
            cur.execute(
                "INSERT INTO access_tokens "
                f"({_column_list(ACCESS_TOKEN_COLUMNS)}) "
                f"VALUES ({_placeholders(ACCESS_TOKEN_COLUMNS)}) "
                "ON CONFLICT (id) DO UPDATE SET "
                "user_id = EXCLUDED.user_id, "
                "developer_key_id = EXCLUDED.developer_key_id, "
                "token = EXCLUDED.token, "
                "crypted_token = EXCLUDED.crypted_token, "
                "token_hint = EXCLUDED.token_hint, "
                "purpose = EXCLUDED.purpose, "
                "workflow_state = EXCLUDED.workflow_state",
                (
                    ACTOR_TOKEN_ID,
                    ACTOR_USER_ID,
                    ACTOR_KEY_ID,
                    token,
                    hash_token(token, secret),
                    token[:5],
                    "Pilot posture check",
                    "active",
                ),
            )
            cur.execute(
                f"SELECT {_column_list(DEVELOPER_KEY_COLUMNS)} "
                "FROM developer_keys WHERE id = %s",
                (ACTOR_KEY_ID,),
            )
            self._credential_rows["developer_keys"] = cur.fetchone()
            cur.execute(
                "INSERT INTO developer_keys (id, name, workflow_state, "
                "api_key, scopes) VALUES (%s, %s, %s, %s, %s) "
                "ON CONFLICT (id) DO UPDATE SET "
                "workflow_state = EXCLUDED.workflow_state",
                (ACTOR_KEY_ID, "Pilot posture key", "active", "pilot-posture-key", []),
            )

    def _remember_generation(self, scope: str) -> None:
        if scope not in self._generation_rows:
            self._generation_rows[scope] = self.generation(scope)

    def restore(self) -> list[str]:
        """Put back everything the check wrote."""
        problems: list[str] = []
        with self.connection.cursor() as cur:
            for scope, row in self._generation_rows.items():
                if row is None:
                    cur.execute("DELETE FROM sync_generations WHERE scope = %s", (scope,))
                    continue
                cur.execute(
                    "INSERT INTO sync_generations "
                    f"({_column_list(GENERATION_COLUMNS)}) "
                    f"VALUES ({_placeholders(GENERATION_COLUMNS)}) "
                    "ON CONFLICT (scope) DO UPDATE SET "
                    "generation = EXCLUDED.generation, "
                    "applied_at = EXCLUDED.applied_at, "
                    "state = EXCLUDED.state, source_id = EXCLUDED.source_id",
                    row,
                )
            token_row = self._credential_rows.get("access_tokens")
            if token_row is None:
                cur.execute("DELETE FROM access_tokens WHERE id = %s", (ACTOR_TOKEN_ID,))
            else:
                cur.execute(
                    "INSERT INTO access_tokens "
                    f"({_column_list(ACCESS_TOKEN_COLUMNS)}) "
                    f"VALUES ({_placeholders(ACCESS_TOKEN_COLUMNS)}) "
                    "ON CONFLICT (id) DO UPDATE SET "
                    "user_id = EXCLUDED.user_id, "
                    "developer_key_id = EXCLUDED.developer_key_id, "
                    "token = EXCLUDED.token, "
                    "crypted_token = EXCLUDED.crypted_token, "
                    "token_hint = EXCLUDED.token_hint, "
                    "purpose = EXCLUDED.purpose, "
                    "workflow_state = EXCLUDED.workflow_state",
                    token_row,
                )
            key_row = self._credential_rows.get("developer_keys")
            if key_row is None:
                cur.execute("DELETE FROM developer_keys WHERE id = %s", (ACTOR_KEY_ID,))
            else:
                cur.execute(
                    "INSERT INTO developer_keys "
                    f"({_column_list(DEVELOPER_KEY_COLUMNS)}) "
                    f"VALUES ({_placeholders(DEVELOPER_KEY_COLUMNS)}) "
                    "ON CONFLICT (id) DO UPDATE SET "
                    "name = EXCLUDED.name, "
                    "workflow_state = EXCLUDED.workflow_state, "
                    "api_key = EXCLUDED.api_key, scopes = EXCLUDED.scopes",
                    key_row,
                )
        return problems


# ---------------------------------------------------------------------------
# The proofs
# ---------------------------------------------------------------------------


@dataclasses.dataclass
class Context:
    """Everything the proofs need."""

    posture: Posture
    edge: front.Edge
    port: PostureRun | SystemdService
    ledger: Ledger
    token: str
    upstream_port: int

    def headers(self) -> dict[str, str]:
        """The caller's headers: the bearer the port's table accepts."""
        return {"Authorization": f"Bearer {self.token}"}

    def url(self, path: str, query: str = "") -> str:
        """The edge's URL for a path and a query string."""
        return f"{self.edge.url}{path}{query}"

    def port_pid(self) -> int:
        """The PID of the process that is answering right now."""
        return self.port.pid()


def upstream_hits() -> int:
    """How many times the stand-in Rails has answered."""
    return front.hits()


def prove_the_deployment_is_the_shipped_posture(ctx: Context) -> Proof:
    """The unit states the pilot posture, and the edge names the same Rails.

    Everything else this check proves is about the deployment, so the
    deployment is proved first: the unit's mode, pair, origin, scope and
    bound are the pilot's, the unit carries no secret, and the Rails
    instance the port delegates to is the instance the edge's own upstream
    names.
    """
    name = "the-deployment-is-the-shipped-posture"
    problems: list[str] = []
    posture = ctx.posture
    if posture.mode != PILOT_MODE:
        problems.append(f"the mode is {posture.mode!r}, not {PILOT_MODE!r}")
    if posture.pair != PILOT_PAIR:
        problems.append(f"the pair is {posture.pair!r}, not {PILOT_PAIR!r}")
    if posture.scope != PILOT_SCOPE:
        problems.append(f"the scope is {posture.scope!r}, not {PILOT_SCOPE!r}")
    if posture.bound_seconds != PILOT_BOUND_SECONDS:
        problems.append(
            f"the bound is {posture.bound_seconds}, not {PILOT_BOUND_SECONDS}"
        )
    unit_text = posture.unit_path.read_text()
    leaked = [name for name in SECRET_VARS if name in unit_environment(unit_text)]
    if leaked:
        problems.append(f"the unit carries {', '.join(leaked)}")
    edge_authority = edge_rails_authority(SHIPPED_CONF.read_text())
    if origin_authority(posture.origin) != edge_authority:
        problems.append(
            f"the unit delegates to {origin_authority(posture.origin)!r} and "
            f"the edge routes to {edge_authority!r}: the port would hand a "
            "stale request to a different Rails than the edge's"
        )
    if problems:
        return Proof(name, FAIL, "; ".join(problems))
    return Proof(
        name,
        PASS,
        f"the unit states {posture.mode} with the pair {posture.pair!r}, "
        f"the scope {posture.scope!r} and the bound {posture.bound_seconds}s, "
        f"and both the unit and the edge name {edge_authority}",
    )


def route_value_problems(
    entries: list[str], posture: Posture
) -> list[str]:
    """What is wrong with the environment the running process received.

    The one implementation of the assertion, so the proof and the
    negative control cannot drift apart: the proof asks whether the
    running process got the whole pair, and the negative control asks
    the same question about the process systemd started from the
    UNQUOTED unit.
    """
    prefix = "STAR_EDGE_RUST_ROUTES="
    route_entries = [entry for entry in entries if entry.startswith(prefix)]
    problems: list[str] = []
    if len(route_entries) != 1:
        problems.append(
            f"the process carries {len(route_entries)} {prefix} entries, not "
            "exactly 1: systemd split the assignment"
        )
    else:
        received = route_entries[0][len(prefix) :]
        if received != posture.pair:
            problems.append(
                f"the process received {received!r}, not {posture.pair!r}"
            )
    stray = [entry for entry in entries if entry == posture.path()]
    if stray:
        problems.append(
            f"the process carries {stray[0]!r} as an entry of its own: "
            "systemd split the route value into two assignments"
        )
    for variable, expected in (
        ("STAR_EDGE_MODE", posture.mode),
        ("STAR_EDGE_FRESHNESS_SCOPE", posture.scope),
        ("STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS", str(posture.bound_seconds)),
    ):
        values = [
            entry[len(variable) + 1 :]
            for entry in entries
            if entry.startswith(variable + "=")
        ]
        if values != [expected]:
            problems.append(
                f"the process received {variable}={values}, not {expected!r}"
            )
    return problems


def prove_the_running_process_received_the_exact_route_value(ctx: Context) -> Proof:
    """The RUNNING process carries the whole route value, in ONE variable.

    The value is read out of the running process's own environment —
    `/proc/<pid>/environ` for the systemd-started service — and NOT out
    of a Python re-parse of the unit file. That re-parse is what read
    the unquoted `STAR_EDGE_RUST_ROUTES=GET /api/v1/courses` as one
    value, so every test passed while systemd would have handed the
    service `GET` and ignored the rest.

    So the proof asserts three things about the process that is
    answering right now:

    * exactly ONE environment entry carries the route variable;
    * its value is the whole pair, byte for byte;
    * no second entry carries the path on its own — the assignment
      systemd would have made if it had split the line.
    """
    name = "the-running-process-received-the-exact-route-value"
    try:
        entries = ctx.port.process_environment()
    except (OSError, RuntimeError) as error:
        return Proof(
            name,
            BLOCKED,
            f"the running process's own environment could not be read: {error}",
        )
    reasons = route_value_problems(entries, ctx.posture)
    prefix = "STAR_EDGE_RUST_ROUTES="
    manager = ""
    if isinstance(ctx.port, SystemdService):
        # systemd's own view of the unit, for the record. The verdict
        # below is the running process's environment, not this.
        manager = ctx.port.manager_environment()
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        f"the running process (pid {ctx.port_pid()}) received "
        f"{prefix}{ctx.posture.pair} as ONE environment entry, with no second "
        "assignment carrying the path, and the mode, the scope and the bound "
        "the unit states"
        + (f"; systemd's own view of the unit: {manager}" if manager else ""),
    )


def prove_fresh_generation_is_served_by_rust(ctx: Context) -> Proof:
    """A fresh generation: the port answers, and Rails is never consulted.

    This is also the proof that the caller's bearer is a credential the
    port's own `access_tokens` table accepts: the port answered the
    listing, so it resolved the caller, and it answered with an array —
    a bearer it did not know would have been a 401.
    """
    name = "a-fresh-generation-is-served-by-rust"
    ctx.ledger.set_fresh(ctx.posture.scope)
    before = upstream_hits()
    status, headers, body = fetch(
        ctx.url(ctx.posture.path()), headers=ctx.headers()
    )
    hits = upstream_hits() - before
    reasons: list[str] = []
    if status != 200:
        reasons.append(f"the status was {status}, not 200")
    if headers.get(BACKEND_HEADER) != "rust":
        reasons.append(
            f"the edge stamped {headers.get(BACKEND_HEADER)!r}, not 'rust'"
        )
    if headers.get(FRESHNESS_HEADER) != "fresh":
        reasons.append(
            f"the freshness verdict was {headers.get(FRESHNESS_HEADER)!r}, "
            "not 'fresh'"
        )
    if headers.get(MARKER_HEADER) == MARKER_VALUE:
        reasons.append("the stand-in Rails answered: the port did not")
    if hits != 0:
        reasons.append(f"the stand-in Rails was consulted {hits} times, not 0")
    if body_shape(body) != "array":
        reasons.append(
            f"the body was a {body_shape(body)}, not the port's listing array"
        )
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "200, the edge stamped rust, the port's freshness verdict was "
        "fresh, the stand-in Rails was consulted 0 times and the port "
        "answered with its own listing array",
    )


def prove_stale_generation_is_served_by_rails(ctx: Context) -> Proof:
    """A stale generation: the request is handed to Rails.

    The port's copy is too old to vouch for, so the port delegates — and
    the delegation is visible: the stand-in Rails answers, exactly once.
    """
    name = "a-stale-generation-is-served-by-rails"
    if not ctx.ledger.expire(ctx.posture.scope, ctx.posture.bound_seconds + 5.0):
        return Proof(
            name,
            BLOCKED,
            "the generation row could not be aged past the bound: there is "
            "no row to age",
        )
    before = upstream_hits()
    status, headers, body = fetch(
        ctx.url(ctx.posture.path()), headers=ctx.headers()
    )
    hits = upstream_hits() - before
    reasons: list[str] = []
    if status != 200:
        reasons.append(f"the status was {status}, not 200")
    if headers.get(FRESHNESS_HEADER) != "stale":
        reasons.append(
            f"the freshness verdict was {headers.get(FRESHNESS_HEADER)!r}, "
            "not 'stale'"
        )
    if headers.get(MARKER_HEADER) != MARKER_VALUE:
        reasons.append("the stand-in Rails did not answer")
    if hits != 1:
        reasons.append(
            f"the stand-in Rails was consulted {hits} times, not exactly 1"
        )
    if body_shape(body) != "object":
        reasons.append(f"the body was a {body_shape(body)}, not the stand-in's")
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "200, the port's freshness verdict was stale, the port handed the "
        "request on and the stand-in Rails was consulted exactly once",
    )


def prove_missing_generation_is_served_by_rails(ctx: Context) -> Proof:
    """A missing generation: there is nothing to vouch for, so Rails answers."""
    name = "a-missing-generation-is-served-by-rails"
    ctx.ledger.remove(ctx.posture.scope)
    before = upstream_hits()
    status, headers, body = fetch(
        ctx.url(ctx.posture.path()), headers=ctx.headers()
    )
    hits = upstream_hits() - before
    reasons: list[str] = []
    if status != 200:
        reasons.append(f"the status was {status}, not 200")
    if headers.get(FRESHNESS_HEADER) != "missing":
        reasons.append(
            f"the freshness verdict was {headers.get(FRESHNESS_HEADER)!r}, "
            "not 'missing'"
        )
    if headers.get(MARKER_HEADER) != MARKER_VALUE:
        reasons.append("the stand-in Rails did not answer")
    if hits != 1:
        reasons.append(
            f"the stand-in Rails was consulted {hits} times, not exactly 1"
        )
    if body_shape(body) != "object":
        reasons.append(f"the body was a {body_shape(body)}, not the stand-in's")
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "200, the port's freshness verdict was missing, the port handed the "
        "request on and the stand-in Rails was consulted exactly once",
    )


def prove_a_write_on_the_admitted_path_reaches_rails(ctx: Context) -> Proof:
    """A write on the admitted path reaches Rails, and never the port.

    The method is part of the edge's key, so a POST on the admitted path
    is a different pair. Writes stay on Rails: the pilot reads.
    """
    name = "a-write-on-the-admitted-path-reaches-rails"
    before = upstream_hits()
    status, headers, body = fetch(
        ctx.url(ctx.posture.path()),
        method="POST",
        headers=ctx.headers(),
        data=b"{}",
    )
    hits = upstream_hits() - before
    reasons: list[str] = []
    if status != 200:
        reasons.append(f"the status was {status}, not 200")
    if headers.get(BACKEND_HEADER) != "canvas":
        reasons.append(
            f"the edge stamped {headers.get(BACKEND_HEADER)!r}, not 'canvas'"
        )
    if headers.get(MARKER_HEADER) != MARKER_VALUE:
        reasons.append("the stand-in Rails did not answer")
    if hits != 1:
        reasons.append(
            f"the stand-in Rails was consulted {hits} times, not exactly 1"
        )
    if body_shape(body) != "object":
        reasons.append(f"the body was a {body_shape(body)}, not the stand-in's")
    if stand_in_path(body) != ctx.posture.path():
        reasons.append(
            f"the stand-in saw {stand_in_path(body)!r}, not the request's own path"
        )
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "the POST reached the stand-in Rails, which was consulted exactly "
        "once, and the port was never asked",
    )


def prove_a_query_string_stays_on_rails(ctx: Context) -> Proof:
    """A query string is a different pair: it stays on Rails.

    The edge's key carries the query string, so `?per_page=2` is not the
    pair that was enabled. The port's own allowlist matches the method
    and the path only, so the EDGE is what keeps the paginated and the
    filtered listing on Rails.
    """
    name = "a-query-string-stays-on-rails"
    query = "?per_page=2"
    before = upstream_hits()
    status, headers, body = fetch(
        ctx.url(ctx.posture.path(), query), headers=ctx.headers()
    )
    hits = upstream_hits() - before
    reasons: list[str] = []
    if status != 200:
        reasons.append(f"the status was {status}, not 200")
    if headers.get(BACKEND_HEADER) != "canvas":
        reasons.append(
            f"the edge stamped {headers.get(BACKEND_HEADER)!r}, not 'canvas'"
        )
    if headers.get(MARKER_HEADER) != MARKER_VALUE:
        reasons.append("the stand-in Rails did not answer")
    if hits != 1:
        reasons.append(
            f"the stand-in Rails was consulted {hits} times, not exactly 1"
        )
    if body_shape(body) != "object":
        reasons.append(f"the body was a {body_shape(body)}, not the stand-in's")
    if stand_in_path(body) != f"{ctx.posture.path()}{query}":
        reasons.append(
            f"the stand-in saw {stand_in_path(body)!r}, not the request's own "
            f"path and query string"
        )
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        f"the GET with {query} reached the stand-in Rails, which was "
        "consulted exactly once: the query string is a different pair and "
        "the port was never asked",
    )


def prove_the_stopped_candidate_fails_with_the_edge_502(ctx: Context) -> Proof:
    """With the port down, the edge's own 502 — never a silent Rails answer.

    A silent answer from Rails here would mean the rollback had already
    happened, and the proof after it would prove nothing.
    """
    name = "the-stopped-candidate-fails-with-the-edge-502"
    ctx.port.stop()
    if front.port_is_open(int(ctx.port.port)):
        return Proof(name, BLOCKED, "star-http did not stop: the proof needs it down")
    before = upstream_hits()
    status, headers, body = fetch(
        ctx.url(ctx.posture.path()), headers=ctx.headers()
    )
    hits = upstream_hits() - before
    reasons: list[str] = []
    if status != 502:
        reasons.append(f"the status was {status}, not the edge's own 502")
    if headers.get(BACKEND_HEADER) != "rust":
        reasons.append(
            f"the edge stamped {headers.get(BACKEND_HEADER)!r}, not 'rust'"
        )
    if headers.get(MARKER_HEADER) == MARKER_VALUE:
        reasons.append("the stand-in Rails answered: the failure was hidden")
    if hits != 0:
        reasons.append(f"the stand-in Rails was consulted {hits} times, not 0")
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "the edge's own 502, the edge stamped rust, the stand-in Rails was "
        "consulted 0 times: the failure was visible, never a silent answer "
        "from Rails",
    )


def prove_the_rollback_answers_while_the_candidate_is_stopped(ctx: Context) -> Proof:
    """The shipped rollback, run as shipped, while the port is down.

    The switch empties the allowlist file and reloads the edge: a file and
    a reload, nothing the port owns, so it works exactly when the port
    cannot be started — which is what it is for.
    """
    name = "the-rollback-answers-while-the-candidate-is-stopped"
    ctx.edge.run_the_shipped_switch()
    if front.active_map_entries((ctx.edge.prefix / "enabled.map").read_text()):
        return Proof(
            name, BLOCKED, "the shipped switch did not empty the allowlist file"
        )
    # A reload is asynchronous: wait until the pair's answer changes before
    # judging the switch, so the assertion is about the switch and not about
    # worker timing.
    deadline = time.monotonic() + 10.0
    status, headers, body = 0, {}, ""
    hits = 0
    while time.monotonic() < deadline:
        before = upstream_hits()
        status, headers, body = fetch(
            ctx.url(ctx.posture.path()), headers=ctx.headers()
        )
        hits = upstream_hits() - before
        if headers.get(MARKER_HEADER) == MARKER_VALUE:
            break
        time.sleep(0.25)
    reasons: list[str] = []
    if status != 200:
        reasons.append(f"the status was {status}, not 200")
    if headers.get(BACKEND_HEADER) != "canvas":
        reasons.append(
            f"the edge stamped {headers.get(BACKEND_HEADER)!r}, not 'canvas'"
        )
    if headers.get(MARKER_HEADER) != MARKER_VALUE:
        reasons.append("the stand-in Rails did not answer")
    if hits != 1:
        reasons.append(
            f"the stand-in Rails was consulted {hits} times, not exactly 1"
        )
    if front.port_is_open(int(ctx.port.port)):
        reasons.append("star-http was still listening")
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "the shipped switch emptied the allowlist and the edge reloaded: "
        "the same URL was answered by the stand-in Rails, consulted "
        "exactly once, while star-http stayed down",
    )


# ---------------------------------------------------------------------------
# The run
# ---------------------------------------------------------------------------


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
            front.SHIPPED_CONF,
        )
    )
    return conf


def render_report(proofs: list[Proof], label: str = "pilot posture") -> str:
    """The report the check prints: one line per proof, then a summary."""
    lines = [
        f"{label}: {proof.verdict}  {proof.name} — {proof.detail}"
        for proof in proofs
    ]
    passed = sum(1 for proof in proofs if proof.verdict == PASS)
    failed = sum(1 for proof in proofs if proof.verdict == FAIL)
    blocked = sum(1 for proof in proofs if proof.verdict == BLOCKED)
    lines.append(
        f"{label}: {passed} passed, {failed} failed, {blocked} blocked"
    )
    return "\n".join(lines)


def verdict_payload(
    proofs: list[Proof], code: int, check_name: str = "pilot_posture"
) -> dict:
    """The verdict file the CI archives: the proofs and the exit code.

    It carries the verdicts and the evidence strings — and nothing else:
    no DSN, no token, no response body.
    """
    return {
        "check": check_name,
        "exit_code": code,
        "proofs": [
            {"name": proof.name, "verdict": proof.verdict, "detail": proof.detail}
            for proof in proofs
        ],
        "summary": {
            "passed": sum(1 for proof in proofs if proof.verdict == PASS),
            "failed": sum(1 for proof in proofs if proof.verdict == FAIL),
            "blocked": sum(1 for proof in proofs if proof.verdict == BLOCKED),
        },
    }


def negative_control_main(args: argparse.Namespace) -> int:
    """The NEGATIVE CONTROL: the unquoted unit, started by systemd.

    The defect the owner found, proved against real systemd: an unquoted
    `Environment=NAME=value with spaces` assignment is split at the
    whitespace, so the service receives `GET` and never the path.

    What systemd does with the split depends on the program: a program
    that does not read the variable comes up with the broken value, and
    the release binary REFUSES to start (the split value is not a
    `METHOD /path`). Both are the defect, so the control accepts either
    and fails only when the unquoted unit somehow produced the whole
    pair — that would mean the rule the parser and the proof share is
    wrong, and every proof built on it would be vacuous.
    """
    proofs: list[Proof] = []
    unit_path = Path(args.unit)
    try:
        posture = posture_from_unit(unit_path.read_text(), unit_path)
    except (OSError, ValueError) as error:
        print(
            f"pilot posture control: the control refused to run: {error}",
            file=sys.stderr,
        )
        return 2

    prefix = Path(tempfile.mkdtemp(prefix="pilot-posture-control."))
    upstream = None
    service: SystemdService | None = None
    try:
        upstream_port = front.free_port()
        upstream = http.server.ThreadingHTTPServer(
            ("127.0.0.1", upstream_port), front.MockRails
        )
        threading.Thread(target=upstream.serve_forever, daemon=True).start()

        service = SystemdService(
            # systemd's ExecStart has to be an absolute path.
            str(Path(args.binary).resolve()),
            args.database_url,
            args.jwt_secret,
            posture,
            f"http://127.0.0.1:{upstream_port}",
            front.free_port(),
            prefix,
            unit_path.read_text(),
            unit_path,
            unquoted=True,
        ).install()
        entries: list[str] = []
        try:
            service.start(wait=10.0)
            entries = service.process_environment()
        except (RuntimeError, OSError):
            # The unit did not stay up: the split value is not a
            # `METHOD /path`, so the release binary refuses to start.
            # That is the defect, and systemd's own view says what it
            # built.
            entries = []
        manager = service.manager_environment()
        split_in_manager = (
            f"{ROUTES_VAR}=GET" in manager and posture.path() not in manager
        )
        received = [
            entry[len(ROUTES_VAR) + 1 :]
            for entry in entries
            if entry.startswith(ROUTES_VAR + "=")
        ]

        name = "the-unquoted-route-value-is-split-by-systemd"
        if received == [posture.pair]:
            proofs.append(
                Proof(
                    name,
                    FAIL,
                    f"the unquoted unit handed the process the whole pair "
                    f"{posture.pair!r}: systemd did not split it, so the rule "
                    "the parser and the proof share is wrong",
                )
            )
        elif received == ["GET"]:
            proofs.append(
                Proof(
                    name,
                    PASS,
                    "the unquoted unit handed the RUNNING process "
                    f"{ROUTES_VAR}=GET and nothing else: systemd split the "
                    "assignment at the whitespace, exactly as the parser says",
                )
            )
        elif split_in_manager:
            proofs.append(
                Proof(
                    name,
                    PASS,
                    "systemd built the unit's environment with "
                    f"{ROUTES_VAR}=GET and without the path, and the unit "
                    "did not stay up: the split value is not a "
                    "`METHOD /path`, so the port refuses to start with it",
                )
            )
        else:
            proofs.append(
                Proof(
                    name,
                    FAIL,
                    f"the unquoted unit handed the process {ROUTES_VAR}="
                    f"{received}, and systemd's own view of the unit is "
                    f"{manager!r}: neither is the whole pair, and neither "
                    "shows the split the parser refuses",
                )
            )

        # And the check's own assertions on the split value.
        name = "the-check-refuses-the-unit-systemd-would-read-differently"
        unquoted_text = unit_path.read_text().replace(
            f'Environment="{ROUTES_VAR}={posture.pair}"',
            f"Environment={ROUTES_VAR}={posture.pair}",
        )
        try:
            posture_from_unit(unquoted_text, unit_path)
            refused = False
        except ValueError:
            refused = True
        problems = route_value_problems(
            [f"{ROUTES_VAR}=GET"], posture
        )
        if not refused:
            proofs.append(
                Proof(
                    name,
                    FAIL,
                    "the check accepted the unquoted unit: the parser did "
                    "not refuse a unit systemd would read differently",
                )
            )
        elif not problems:
            proofs.append(
                Proof(
                    name,
                    FAIL,
                    "the split value raised no problem: the assertion the "
                    "systemd run uses cannot fail",
                )
            )
        else:
            proofs.append(
                Proof(
                    name,
                    PASS,
                    "the parser refuses the unquoted unit, and the same "
                    "assertion reports the split value as wrong: "
                    f"{problems[0]}",
                )
            )
    except Exception as error:  # noqa: BLE001 - the control reports, it does not crash
        proofs.append(
            Proof(
                "the-unquoted-route-value-is-split-by-systemd",
                BLOCKED,
                f"the control could not be stood up: {error}",
            )
        )
    finally:
        if service is not None:
            with contextlib.suppress(Exception):
                service.kill()
            with contextlib.suppress(Exception):
                service.uninstall()
        if upstream is not None:
            upstream.shutdown()
        shutil.rmtree(prefix, ignore_errors=True)

    code = 0 if proofs and all(p.verdict == PASS for p in proofs) else 1
    print(render_report(proofs, "pilot posture control"))
    if args.verdict_file:
        Path(args.verdict_file).write_text(
            json.dumps(
                verdict_payload(proofs, code, "pilot_posture_control"), indent=2
            )
            + "\n"
        )
    return code


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True)
    parser.add_argument("--database-url", required=True)
    parser.add_argument("--jwt-secret", required=True)
    parser.add_argument(
        "--token",
        default=os.environ.get("STAR_REPLAY_TOKEN", ""),
        help=(
            "the bearer the check acts as; it is seeded into the port's own "
            "access_tokens table, hashed the way the port hashes it"
        ),
    )
    parser.add_argument("--nginx", default="/usr/sbin/nginx")
    parser.add_argument("--unit", default=str(SHIPPED_UNIT))
    parser.add_argument(
        "--systemd",
        action="store_true",
        help=(
            "start the SHIPPED unit through systemd instead of starting the "
            "binary directly: the deployment IS a systemd unit, so the proof "
            "has to run the deployment and read the posture out of the "
            "running process"
        ),
    )
    parser.add_argument(
        "--negative-control",
        action="store_true",
        help=(
            "the NEGATIVE CONTROL: start the shipped unit with the route "
            "value UNQUOTED and prove that systemd splits it, so the check's "
            "assertion is known to be able to fail"
        ),
    )
    parser.add_argument("--verdict-file", default="")
    args = parser.parse_args()

    proofs: list[Proof] = []

    if (args.systemd or args.negative_control) and not (
        shutil.which("sudo") and shutil.which("systemctl")
    ):
        print(
            "pilot posture: the check was asked to start the shipped unit "
            "through systemd, and this machine has no sudo or no systemctl: "
            "the deployment cannot be proved here",
            file=sys.stderr,
        )
        return 2
    if args.negative_control:
        return negative_control_main(args)
    if psycopg is None:
        print(
            "pilot posture: the check needs psycopg to seed the port's own "
            "access_tokens row and to write the generation row",
            file=sys.stderr,
        )
        return 2
    if not args.token.strip():
        print(
            "pilot posture: no bearer was given; the check acts as a "
            "caller and has to seed that caller's own token row",
            file=sys.stderr,
        )
        return 2
    if args.systemd and not (
        shutil.which("sudo") and shutil.which("systemctl")
    ):
        print(
            "pilot posture: the check was asked to start the shipped unit "
            "through systemd, and this machine has no sudo or no systemctl: "
            "the deployment cannot be proved here",
            file=sys.stderr,
        )
        return 2
    refusal = disposable_refusal(args.database_url)
    if refusal:
        print(f"pilot posture: the check refused to run: {refusal}", file=sys.stderr)
        return 2

    unit_path = Path(args.unit)
    try:
        posture = posture_from_unit(unit_path.read_text(), unit_path)
    except (OSError, ValueError) as error:
        print(
            f"pilot posture: the check refused to run: {error}", file=sys.stderr
        )
        return 2

    # systemd's ExecStart has to be an ABSOLUTE path, and the check is
    # called with the path the job was run from.
    binary = str(Path(args.binary).resolve())

    prefix = Path(tempfile.mkdtemp(prefix="pilot-posture-check."))
    edge: front.Edge | None = None
    port: PostureRun | SystemdService | None = None
    upstream = None
    ledger: Ledger | None = None
    try:
        upstream_port = front.free_port()
        upstream = http.server.ThreadingHTTPServer(
            ("127.0.0.1", upstream_port), front.MockRails
        )
        threading.Thread(target=upstream.serve_forever, daemon=True).start()

        ledger = Ledger(args.database_url)
        if not ledger.has_generation_table():
            raise RuntimeError(
                "the port's database has no sync_generations table: the "
                "freshness rule cannot be read, so the deployment cannot be "
                "proved"
            )
        ledger.seed_credential(args.token.strip(), args.jwt_secret)

        if args.systemd:
            # The deployment: the SHIPPED unit, rendered with this run's
            # paths, installed and started by systemd.
            port = SystemdService(
                binary,
                args.database_url,
                args.jwt_secret,
                posture,
                f"http://127.0.0.1:{upstream_port}",
                front.free_port(),
                prefix,
                unit_path.read_text(),
                unit_path,
            ).install().start()
        else:
            port = PostureRun(
                binary,
                args.database_url,
                args.jwt_secret,
                posture,
                f"http://127.0.0.1:{upstream_port}",
            ).start()

        edge_port = front.free_port()
        conf = render_front_edge(prefix, edge_port, upstream_port, int(port.port))
        allowlist = prefix / "enabled.map"
        allowlist.write_text(map_entry(posture.pair))
        edge = front.Edge(args.nginx, prefix, conf, edge_port)

        ctx = Context(
            posture=posture,
            edge=edge,
            port=port,
            ledger=ledger,
            token=args.token.strip(),
            upstream_port=upstream_port,
        )

        proofs.append(prove_the_deployment_is_the_shipped_posture(ctx))
        proofs.append(prove_the_running_process_received_the_exact_route_value(ctx))
        proofs.append(prove_fresh_generation_is_served_by_rust(ctx))
        proofs.append(prove_stale_generation_is_served_by_rails(ctx))
        proofs.append(prove_missing_generation_is_served_by_rails(ctx))
        proofs.append(prove_a_write_on_the_admitted_path_reaches_rails(ctx))
        proofs.append(prove_a_query_string_stays_on_rails(ctx))
        proofs.append(prove_the_stopped_candidate_fails_with_the_edge_502(ctx))
        proofs.append(
            prove_the_rollback_answers_while_the_candidate_is_stopped(ctx)
        )
    except SystemExit as error:
        # render_conf refuses to substitute a literal that has drifted, and
        # a refusal is not a crash: the shipped configuration and the check
        # have drifted apart, and the check cannot be trusted.
        proofs.append(
            Proof(
                "the-deployment-is-the-shipped-posture",
                BLOCKED,
                f"the shipped front edge configuration drifted from the "
                f"check: {error}",
            )
        )
    except Exception as error:  # noqa: BLE001 - the check reports, it does not crash
        proofs.append(
            Proof(
                "the-deployment-is-the-shipped-posture",
                BLOCKED,
                f"the deployment could not be stood up: {error}",
            )
        )
    finally:
        if edge is not None:
            edge.stop()
        if port is not None:
            # The cleanup must not hide the report either: a service that
            # would not stop is a fact about the run, not a crash.
            with contextlib.suppress(Exception):
                port.kill()
            if isinstance(port, SystemdService):
                with contextlib.suppress(Exception):
                    port.uninstall()
        if ledger is not None:
            # The restore must not hide the report: a failure to put the
            # database back is reported, not raised over the proofs.
            try:
                problems = ledger.restore()
            except Exception as error:  # noqa: BLE001 - the check reports
                problems = [f"the database could not be put back: {error}"]
            ledger.close()
            for problem in problems:
                proofs.append(
                    Proof("the-check-restores-what-it-mutated", FAIL, problem)
                )
        if upstream is not None:
            upstream.shutdown()
        shutil.rmtree(prefix, ignore_errors=True)

    code = 0 if proofs and all(p.verdict == PASS for p in proofs) else 1
    print(render_report(proofs))
    if args.verdict_file:
        Path(args.verdict_file).write_text(
            json.dumps(verdict_payload(proofs, code), indent=2) + "\n"
        )
    return code


if __name__ == "__main__":
    sys.exit(main())
