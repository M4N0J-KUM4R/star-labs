#!/usr/bin/env python3
"""Who may be answered from the port's copy, and who is handed to Rails.

The edge's rule says which REQUEST SHAPE may reach the port: the method,
the path and the query string. It says nothing about WHO is asking, so on
a shared endpoint an ordinary caller with a valid Canvas token reaches
the Rust tier exactly as the pilot actor does. Giving only the teacher a
pilot credential excludes nobody.

The identity gate is the rule that knows who is asking. The pilot
credential is an access token issued under ONE dedicated developer key;
the environment variable `STAR_EDGE_PILOT_DEVELOPER_KEY_ID` names that
key's id in the port's own `developer_keys` table. The gate is asked
BEFORE the freshness rule:

  * the allowlist says which request shape may reach the port;
  * the identity gate says who may be answered from the port's copy —
    every other caller is delegated to Rails **with its own bearer**,
    whatever the copy's age is, so Canvas decides what they see;
  * the freshness rule then says whether the copy may answer at all.

This check stands the deployment up the way the sibling checks do — the
SHIPPED `infra/star-edge/nginx.conf`, the REAL binary, the real pilot
posture — and proves, run by run:

| the proof | what must happen |
|---|---|
| `the-pilot-actor-is-answered-by-rust` | 200, the upstream consulted **0** times, no marker header, identity `pilot` |
| `an-ordinary-student-is-delegated-to-rails` | 200, the upstream consulted exactly **once**, marker header present, identity `delegated`, and the stand-in received the **student's own bearer** |
| `an-ordinary-observer-is-delegated-to-rails` | the same, with the observer's own bearer |
| `a-caller-with-no-bearer-is-delegated-to-rails` | the upstream consulted exactly once, identity `delegated` |
| `a-stale-generation-sends-the-pilot-actor-to-rails` | the upstream consulted exactly once, identity `pilot`, freshness `stale` |
| `a-revoked-pilot-key-is-refused` | the pilot credential is refused at once: the upstream consulted once, identity `delegated` |
| `a-deployment-without-the-gate-says-open` | with no gate configured the port answers as it did before and SAYS so: identity `open` |
| `the-ports-copy-matches-canvas-for-the-pilot` | the port's OWN copy answers exactly what Canvas answered for the pilot |
| `the-ports-copy-matches-canvas-for-the-student` | the same, for the student |
| `the-ports-copy-matches-canvas-for-the-observer` | the same, for the observer |

The last three compare the port's own copy with the recorded Canvas cases.
The gate hides the copy from an ordinary caller — that is what it is FOR —
so the copy is read from a port in the posture it had before the gate
existed: it answers what it owns, for every caller, from its own database.
Without this comparison the recording only ever proved what Rails answers:
the delegated answers are compared with the stand-in, which replays the
recording, so a copy that had drifted from Canvas would never be noticed.

The three callers hold three DIFFERENT credentials: the pilot's is issued
under the dedicated pilot key, the student's and the observer's are
ordinary Canvas credentials under ordinary keys.

"Reached Rails" is a COUNT here: the stand-in counts every request that
reaches it, and records the credential it was given, so the count is an
observation and not an inference. No bearer is ever printed — the
assertions compare credentials and report only whether they matched.

Usage:
    pilot_identity_check.py --binary target/release/star-http \\
        --database-url ... --jwt-secret ... --pilot-token ... \\
        --student-token ... --observer-token ... --verdict-file out.json
"""

from __future__ import annotations

import argparse
import contextlib
import dataclasses
import http.server
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import threading
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

TOOLS = pathlib.Path(__file__).resolve().parent
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

# The sibling module ships the front edge's rendering, its ports, its
# waiting, the token hash the port looks a credential up with and the rule
# that keeps a check away from a database that does not look disposable.
# Importing it keeps one implementation of those things: a second one would
# drift from the first.
import pilot_identity_cases as cases  # noqa: E402
import pilot_posture_check as posture  # noqa: E402
import star_edge_check as front  # noqa: E402

try:
    import psycopg
except ImportError:  # pragma: no cover - the check reports, it does not crash
    psycopg = None  # type: ignore[assignment]


PASS = posture.PASS
FAIL = posture.FAIL
BLOCKED = posture.BLOCKED

IDENTITY_HEADER = "x-star-edge-identity"
BACKEND_HEADER = "x-star-edge-backend"
FRESHNESS_HEADER = "x-star-edge-freshness"

REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]
SHIP_DIR = REPO_ROOT / "infra" / "star-edge"
SHIPPED_CONF = SHIP_DIR / "nginx.conf"

# The one request shape the pilot admits: the method, the path and NO query
# string. The edge's key carries the query string, so an anchored entry
# admits this shape and nothing else.
PILOT_PAIR = "GET /api/v1/courses"
PILOT_PATH = "/api/v1/courses"

# The credentials. The pilot's is issued under the dedicated pilot key; the
# other two are ordinary Canvas credentials under ordinary keys. The ids
# are the port's own table ids, and they are disposable: the check writes
# them and takes them away again.
PILOT_KEY_ID = 901
PILOT_TOKEN_ID = 901
PILOT_USER_ID = 1

STUDENT_KEY_ID = 902
STUDENT_TOKEN_ID = 902
STUDENT_USER_ID = 3

OBSERVER_KEY_ID = 903
OBSERVER_TOKEN_ID = 903
OBSERVER_USER_ID = 8

PILOT_KEY_NAME = "Pilot identity key"
SCOPE = "default"
BOUND_SECONDS = 300

# The api_key of each seeded key. `developer_keys.api_key` carries a UNIQUE
# index (idx_developer_keys_api_key), so two keys cannot share one value —
# not even for a disposable fixture: the second insert is refused by the
# database before the check can prove anything. Each key gets its own.
PILOT_API_KEY = "pilot-identity-pilot-key"
STUDENT_API_KEY = "pilot-identity-student-key"
OBSERVER_API_KEY = "pilot-identity-observer-key"

# The source id the check writes into the generation row. It names the
# check, not a source: the row is a fixture, and says so.
CHECK_SOURCE_ID = "pilot-identity-check"

EXIT_OK = 0
EXIT_FAILED = 1


# ---------------------------------------------------------------------------
# The pure part: what one answer showed, and what it has to satisfy
# ---------------------------------------------------------------------------


def _header_values(headers: Any, name: str) -> list[str]:
    """Every value a header carries, in the order it was sent.

    A live answer is an `email.message.Message`, whose `items()` yields every
    value of a repeated header in order; a dict (what the unit tests build)
    and a list of pairs are read the same way, and both keep the ORDER: the
    port's stamp comes first, the edge's comes last.
    """
    wanted = name.lower()
    pairs = headers.items() if hasattr(headers, "items") else headers
    return [str(value) for key, value in pairs if str(key).lower() == wanted]


def first_header(headers: Any, name: str) -> str:
    """The first value of a header: the one the PORT stamped."""
    values = _header_values(headers, name)
    return values[0] if values else ""


def last_header(headers: Any, name: str) -> str:
    """The last value of a header: the one the EDGE stamped."""
    values = _header_values(headers, name)
    return values[-1] if values else ""


@dataclasses.dataclass(frozen=True)
class Observation:
    """What one request to the deployed edge showed.

    The body is never kept: only its shape is reported, so no response
    body can reach a CI log, and the credential the upstream received is
    kept only so the assertions can compare it — never print it.
    """

    status: int
    backend: str
    identity: str
    freshness: str
    marker: str
    upstream_hits: int
    upstream_authorization: str
    edge_backend: str = ""
    body_differences: tuple[str, ...] = ()

    @classmethod
    def from_answer(
        cls,
        status: int,
        headers: Any,
        upstream_hits: int,
        upstream_authorization: str = "",
        body_differences: tuple[str, ...] = (),
    ) -> "Observation":
        """An observation from an answer and what the upstream saw.

        The answer carries `x-star-edge-backend` TWICE, and the two values
        answer different questions:

        * the PORT stamps the one that says who ANSWERED — `rust` when the
          port answered from its own copy, `canvas` when it delegated;
        * the EDGE stamps the one that says which upstream it CHOSE, and it
          adds its stamp AFTER the port's, because nginx appends the
          headers it adds to the ones the upstream sent.

        So the port's stamp is the FIRST value of the header and the edge's
        is the last. The proofs are about who answered, so they read the
        first — the same way every sibling check reads it
        (`star_edge_freshness_check.py` says so in words: "the edge's
        `x-star-edge-backend` stamp names the upstream NGINX chose, not the
        backend that answered"). The edge's own stamp is kept as well, so a
        verdict can show both and a reader can see which is which.
        """
        return cls(
            status=status,
            backend=first_header(headers, BACKEND_HEADER),
            identity=first_header(headers, IDENTITY_HEADER),
            freshness=first_header(headers, FRESHNESS_HEADER),
            marker=first_header(headers, front.MARKER_HEADER.lower()),
            upstream_hits=upstream_hits,
            upstream_authorization=upstream_authorization,
            edge_backend=last_header(headers, BACKEND_HEADER),
            body_differences=body_differences,
        )

    def unobservable(self) -> str | None:
        """Why the answer cannot express the proof, or None when it can.

        An answer without the edge's own stamps cannot say who was asked
        or who answered. That is a blocked proof, not a failed one: the
        interface cannot express the proof, and a blocked proof is never a
        pass.
        """
        if not self.backend:
            return "the edge stamped no backend: the answer cannot express the proof"
        if not self.identity:
            return "the edge stamped no identity: the answer cannot express the proof"
        return None


def rust_reasons(
    observation: Observation,
    *,
    identity: str,
    freshness: str | None = None,
) -> list[str]:
    """Why the observation is not the Rust answer it claims to be.

    The upstream count is part of the assertion: "the port's copy answered"
    means the stand-in Rails was not consulted at all.
    """
    reasons: list[str] = []
    if observation.status != 200:
        reasons.append(f"the status was {observation.status}, not 200")
    if observation.backend != "rust":
        reasons.append(
            f"the port stamped {observation.backend!r}, not 'rust'"
        )
    if observation.identity != identity:
        reasons.append(
            f"the identity verdict is {observation.identity!r}, {identity!r} expected"
        )
    if freshness is not None and observation.freshness != freshness:
        reasons.append(
            f"the freshness verdict is {observation.freshness!r}, {freshness!r} expected"
        )
    if observation.upstream_hits != 0:
        reasons.append(
            f"the upstream was consulted {observation.upstream_hits} times, 0 expected"
        )
    if observation.marker:
        reasons.append("the upstream's marker header is on the answer: Rails answered it")
    return reasons


def rails_reasons(
    observation: Observation,
    *,
    identity: str,
    expected_authorization: str = "",
    freshness: str | None = None,
) -> list[str]:
    """Why the observation is not the Rails answer it claims to be.

    `expected_authorization` is the credential the stand-in must have
    received: a delegated caller keeps its own bearer, so Canvas decides
    what it sees. The credential itself is never reported — only whether
    it was the caller's own.
    """
    reasons: list[str] = []
    if observation.status != 200:
        reasons.append(f"the status was {observation.status}, not 200")
    if observation.backend != "canvas":
        reasons.append(
            f"the port stamped {observation.backend!r}, not 'canvas'"
        )
    if observation.identity != identity:
        reasons.append(
            f"the identity verdict is {observation.identity!r}, {identity!r} expected"
        )
    if freshness is not None and observation.freshness != freshness:
        reasons.append(
            f"the freshness verdict is {observation.freshness!r}, {freshness!r} expected"
        )
    if observation.upstream_hits != 1:
        reasons.append(
            f"the upstream was consulted {observation.upstream_hits} times, "
            "exactly once expected"
        )
    if observation.marker != front.MARKER_VALUE:
        reasons.append("the upstream's marker header is missing")
    if expected_authorization and observation.upstream_authorization != expected_authorization:
        reasons.append("the upstream did not receive the caller's own bearer")
    if observation.body_differences:
        reasons.append(
            "the answer is not the recorded Canvas case: "
            + "; ".join(observation.body_differences)
        )
    return reasons


def exit_code(proofs: list["Proof"]) -> int:
    """The exit code a run's proofs mean.

    A blocked proof is not a pass: a run that could not prove the
    deployment fails the job exactly like a run that disproved it, and a
    run with no proofs at all proves nothing.
    """
    if not proofs:
        return EXIT_FAILED
    if all(proof.verdict == PASS for proof in proofs):
        return EXIT_OK
    return EXIT_FAILED


# ---------------------------------------------------------------------------
# The stand-in Rails: it records what it was called with
# ---------------------------------------------------------------------------


class RecordingRails(http.server.BaseHTTPRequestHandler):
    """A stand-in for the Rails instance the edge delegates to.

    It answers with the marker header, so "the upstream was consulted"
    is a header the caller can see, and it RECORDS the Authorization
    header it was called with, so the check can prove that a delegated
    caller reached Rails with its OWN credential.

    It also answers with the RECORDED Canvas body for the caller it was
    called with, when the check loaded one. The recording
    (`pilot_identity_cases.json`) is what a live Canvas answered for that
    identity, so the stand-in holds the truth the port has to hand over
    unchanged: a delegated caller has to come back with the body Canvas
    gives that identity, not with the teacher's body and not with a
    placeholder.
    """

    CALLS: list[dict[str, str]] = []
    LOCK = threading.Lock()
    # The recorded bodies, by the bearer they belong to.
    BODIES: dict[str, Any] = {}

    def _answer(self) -> None:
        with RecordingRails.LOCK:
            RecordingRails.CALLS.append(
                {
                    "path": self.path,
                    "authorization": self.headers.get("Authorization") or "",
                }
            )
        bearer = (self.headers.get("Authorization") or "").removeprefix("Bearer ")
        recorded = RecordingRails.BODIES.get(bearer)
        body = json.dumps(recorded if recorded is not None
                          else {"backend": "rails", "path": self.path}).encode()
        self.send_response(200)
        self.send_header(front.MARKER_HEADER, front.MARKER_VALUE)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802 - the http.server API names them so
        self._answer()

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        self._answer()

    def log_message(self, *args):  # noqa: A003 - silence the access log
        pass

    @classmethod
    def calls(cls) -> list[dict[str, str]]:
        with cls.LOCK:
            return list(cls.CALLS)

    @classmethod
    def reset(cls) -> None:
        with cls.LOCK:
            cls.CALLS = []

    @classmethod
    def count(cls) -> int:
        return len(cls.calls())

    @classmethod
    def last_authorization(cls) -> str:
        calls = cls.calls()
        return calls[-1]["authorization"] if calls else ""


def serve_rails(port: int) -> tuple[http.server.ThreadingHTTPServer, threading.Thread]:
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), RecordingRails)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, thread


# ---------------------------------------------------------------------------
# The port, in the pilot posture, with the gate
# ---------------------------------------------------------------------------


def pilot_key_env() -> str:
    """The environment variable that names the pilot developer key."""
    return "STAR_EDGE_PILOT_DEVELOPER_KEY_ID"


# Everything the edge contributes to the binary's environment. In the
# historical posture none of it is left: the port decides nothing and
# answers what it owns.
EDGE_ENVIRONMENT = (
    "STAR_EDGE_MODE",
    "STAR_EDGE_RUST_ROUTES",
    "STAR_CANVAS_ORIGIN",
    "STAR_EDGE_FRESHNESS_SCOPE",
    "STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS",
)


def port_environment(
    database_url: str,
    jwt_secret: str,
    port: int,
    origin: str,
    pilot_key_id: int | None,
    historical: bool = False,
) -> dict[str, str]:
    """The environment the binary is started with.

    The pilot posture names the edge, the one enabled pair, the Rails
    origin and the freshness rule, and — when the operator named a pilot
    developer key — the key the gate asks about.

    The historical posture leaves all of it out: the port answers what it
    owns, for every caller, from its own database. That is the only way to
    read the copy the gate hides from an ordinary caller.
    """
    env = dict(os.environ)
    env["DATABASE_URL"] = database_url
    env["STAR_JWT_SECRET"] = jwt_secret
    env["STAR_PORT"] = str(port)
    if historical:
        for name in EDGE_ENVIRONMENT + (pilot_key_env(),):
            env.pop(name, None)
        return env
    env["STAR_EDGE_MODE"] = "rails-default"
    env["STAR_EDGE_RUST_ROUTES"] = PILOT_PAIR
    env["STAR_CANVAS_ORIGIN"] = origin
    env["STAR_EDGE_FRESHNESS_SCOPE"] = SCOPE
    env["STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS"] = str(BOUND_SECONDS)
    if pilot_key_id is None:
        env.pop(pilot_key_env(), None)
    else:
        env[pilot_key_env()] = str(pilot_key_id)
    return env


@dataclasses.dataclass
class Port:
    """The real binary, in the pilot posture, with the identity gate.

    `pilot_key_id` is the one thing that changes between two runs: it
    names the developer key the pilot credential is issued under, and
    `None` starts the port with NO gate at all — the deployment that
    forgot to name one.

    `historical` starts the port in the posture it had before the edge
    existed: no `STAR_EDGE_MODE`, no origin, no freshness rule, no gate.
    The port then answers what it owns from its own copy, for every
    caller. That is the only way to read the copy the gate hides from an
    ordinary caller, and the copy is what has to be compared with Canvas.
    """

    binary: str
    database_url: str
    jwt_secret: str
    origin: str
    pilot_key_id: int | None
    historical: bool = False

    def __post_init__(self) -> None:
        self.port = front.free_port()
        self.url = f"http://127.0.0.1:{self.port}"
        env = port_environment(
            database_url=self.database_url,
            jwt_secret=self.jwt_secret,
            port=self.port,
            origin=self.origin,
            pilot_key_id=self.pilot_key_id,
            historical=self.historical,
        )
        self.process = subprocess.Popen(
            [self.binary],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        if not front.wait_for(f"{self.url}/health"):
            self.stop()
            raise RuntimeError("star-http did not start in the pilot posture")

    def stop(self) -> None:
        self.process.terminate()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=10)
        with contextlib.suppress(Exception):
            front.wait_for_port_closed(int(self.port))


# ---------------------------------------------------------------------------
# The credentials and the generation row, seeded the way the port reads them
# ---------------------------------------------------------------------------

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
GENERATION_COLUMNS = ("scope", "generation", "state", "applied_at", "source_id")


class Ledger:
    """The port's own credential rows and its generation row.

    The check writes the rows the pilot credential needs, ages the
    generation row, revokes the pilot key, and puts everything back — so a
    run that leaves state behind makes the next run prove something else.
    """

    def __init__(self, database_url: str) -> None:
        self.database_url = database_url
        self.connection = psycopg.connect(database_url)
        self.connection.autocommit = True
        self._token_rows: dict[int, tuple | None] = {}
        self._key_rows: dict[int, tuple | None] = {}
        # Rows the check DISPLACED: an api_key that a unique index ties to
        # one row, so seeding a key under a new id means taking the row
        # that held the value away. The check puts it back afterwards.
        self._displaced_key_rows: dict[int, tuple | None] = {}
        self._generation_row: tuple | None = None
        self._generation_remembered = False

    def close(self) -> None:
        with contextlib.suppress(Exception):
            self.connection.close()

    def has_generation_table(self) -> bool:
        with self.connection.cursor() as cur:
            cur.execute("SELECT to_regclass('public.sync_generations') IS NOT NULL")
            row = cur.fetchone()
        return bool(row and row[0])

    def missing_users(self, user_ids: tuple[int, ...]) -> list[int]:
        """The callers the database does not know."""
        with self.connection.cursor() as cur:
            cur.execute("SELECT id FROM users WHERE id = ANY(%s) ORDER BY id", (list(user_ids),))
            present = {row[0] for row in cur.fetchall()}
        return [user_id for user_id in user_ids if user_id not in present]

    def generation(self, scope: str) -> tuple | None:
        with self.connection.cursor() as cur:
            cur.execute(
                f"SELECT {', '.join(GENERATION_COLUMNS)} FROM sync_generations "
                "WHERE scope = %s",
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

    def seed_key(self, key_id: int, name: str, api_key: str) -> None:
        """Seed one developer key.

        `developer_keys.api_key` carries a UNIQUE index, so a row that
        already holds this api_key under a DIFFERENT id refuses this
        insert. That happens when an earlier run was interrupted and left
        its key behind, and it happens by construction if two keys are
        given one api_key. Either way the leftover row is disposable: the
        check takes it away and puts it back when it is done.
        """
        with self.connection.cursor() as cur:
            cur.execute(
                f"SELECT {', '.join(DEVELOPER_KEY_COLUMNS)} FROM developer_keys WHERE id = %s",
                (key_id,),
            )
            if key_id not in self._key_rows:
                self._key_rows[key_id] = cur.fetchone()
            cur.execute(
                "SELECT id FROM developer_keys WHERE api_key = %s AND id <> %s",
                (api_key, key_id),
            )
            for (holder,) in cur.fetchall():
                cur.execute(
                    f"SELECT {', '.join(DEVELOPER_KEY_COLUMNS)} FROM developer_keys "
                    "WHERE id = %s",
                    (holder,),
                )
                self._displaced_key_rows[holder] = cur.fetchone()
                cur.execute("DELETE FROM developer_keys WHERE id = %s", (holder,))
            cur.execute(
                "INSERT INTO developer_keys "
                f"({', '.join(DEVELOPER_KEY_COLUMNS)}) "
                f"VALUES ({', '.join(['%s'] * len(DEVELOPER_KEY_COLUMNS))}) "
                "ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, "
                "workflow_state = EXCLUDED.workflow_state, "
                "api_key = EXCLUDED.api_key, scopes = EXCLUDED.scopes",
                (key_id, name, "active", api_key, []),
            )

    def revoke_key(self, key_id: int) -> None:
        """Make a key unusable, the way Canvas' `DeveloperKey#usable?` reads."""
        with self.connection.cursor() as cur:
            cur.execute(
                "UPDATE developer_keys SET workflow_state = 'inactive' WHERE id = %s",
                (key_id,),
            )

    def seed_credential(
        self, token_id: int, user_id: int, key_id: int, token: str, secret: str
    ) -> None:
        """Seed one access-token row, hashed the way the port hashes it.

        The port forwards the caller's `Authorization` header unchanged, so
        a delegated request carries the caller's bearer to Rails; and the
        port's own listing is answered only for a bearer its own
        `access_tokens` table accepts.
        """
        with self.connection.cursor() as cur:
            cur.execute(
                f"SELECT {', '.join(ACCESS_TOKEN_COLUMNS)} FROM access_tokens WHERE id = %s",
                (token_id,),
            )
            if token_id not in self._token_rows:
                self._token_rows[token_id] = cur.fetchone()
            cur.execute(
                "INSERT INTO access_tokens "
                f"({', '.join(ACCESS_TOKEN_COLUMNS)}) "
                f"VALUES ({', '.join(['%s'] * len(ACCESS_TOKEN_COLUMNS))}) "
                "ON CONFLICT (id) DO UPDATE SET user_id = EXCLUDED.user_id, "
                "developer_key_id = EXCLUDED.developer_key_id, token = EXCLUDED.token, "
                "crypted_token = EXCLUDED.crypted_token, token_hint = EXCLUDED.token_hint, "
                "purpose = EXCLUDED.purpose, workflow_state = EXCLUDED.workflow_state",
                (
                    token_id,
                    user_id,
                    key_id,
                    token,
                    posture.hash_token(token, secret),
                    token[:5],
                    "Pilot identity check",
                    "active",
                ),
            )

    def _remember_generation(self, scope: str) -> None:
        if not self._generation_remembered:
            self._generation_row = self.generation(scope)
            self._generation_remembered = True

    def restore(self) -> list[str]:
        """Put back everything the check wrote."""
        problems: list[str] = []
        with self.connection.cursor() as cur:
            for token_id, row in self._token_rows.items():
                if row is None:
                    cur.execute("DELETE FROM access_tokens WHERE id = %s", (token_id,))
                    continue
                cur.execute(
                    "INSERT INTO access_tokens "
                    f"({', '.join(ACCESS_TOKEN_COLUMNS)}) "
                    f"VALUES ({', '.join(['%s'] * len(ACCESS_TOKEN_COLUMNS))}) "
                    "ON CONFLICT (id) DO UPDATE SET user_id = EXCLUDED.user_id, "
                    "developer_key_id = EXCLUDED.developer_key_id, token = EXCLUDED.token, "
                    "crypted_token = EXCLUDED.crypted_token, token_hint = EXCLUDED.token_hint, "
                    "purpose = EXCLUDED.purpose, workflow_state = EXCLUDED.workflow_state",
                    row,
                )
            for key_id, row in self._key_rows.items():
                if row is None:
                    cur.execute("DELETE FROM developer_keys WHERE id = %s", (key_id,))
                    continue
                cur.execute(
                    "INSERT INTO developer_keys "
                    f"({', '.join(DEVELOPER_KEY_COLUMNS)}) "
                    f"VALUES ({', '.join(['%s'] * len(DEVELOPER_KEY_COLUMNS))}) "
                    "ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, "
                    "workflow_state = EXCLUDED.workflow_state, "
                    "api_key = EXCLUDED.api_key, scopes = EXCLUDED.scopes",
                    row,
                )
            # The rows the check took away to seed its own keys go back,
            # so a run leaves the table the way it found it.
            for key_id, row in self._displaced_key_rows.items():
                if row is None:
                    cur.execute("DELETE FROM developer_keys WHERE id = %s", (key_id,))
                    continue
                cur.execute(
                    "INSERT INTO developer_keys "
                    f"({', '.join(DEVELOPER_KEY_COLUMNS)}) "
                    f"VALUES ({', '.join(['%s'] * len(DEVELOPER_KEY_COLUMNS))}) "
                    "ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, "
                    "workflow_state = EXCLUDED.workflow_state, "
                    "api_key = EXCLUDED.api_key, scopes = EXCLUDED.scopes",
                    row,
                )
            if self._generation_remembered:
                if self._generation_row is None:
                    cur.execute("DELETE FROM sync_generations WHERE scope = %s", (SCOPE,))
                else:
                    cur.execute(
                        "INSERT INTO sync_generations "
                        f"({', '.join(GENERATION_COLUMNS)}) "
                        f"VALUES ({', '.join(['%s'] * len(GENERATION_COLUMNS))}) "
                        "ON CONFLICT (scope) DO UPDATE SET generation = EXCLUDED.generation, "
                        "applied_at = EXCLUDED.applied_at, state = EXCLUDED.state, "
                        "source_id = EXCLUDED.source_id",
                        self._generation_row,
                    )
        return problems


# ---------------------------------------------------------------------------
# The edge, rendered from the shipped file
# ---------------------------------------------------------------------------


def map_entry(pair: str) -> str:
    """The edge's allowlist entry for a pair.

    The shipped file asks for anchored, case-sensitive regex entries:
    nginx matches literal map strings case-insensitively, so a literal
    entry would admit "GET /api/v1/COURSES" as well. The edge's key is the
    method, the path and the query string, so the entry is anchored: it
    admits that one request shape and nothing else.
    """
    method, path = pair.split(" ", 1)
    return f'"~^{method} {path}$" star_edge_rust;\n'


def render_edge(prefix: Path, rails_port: int, rust_port: int) -> tuple[Path, int]:
    """Render the SHIPPED nginx.conf for this run's addresses.

    Every environment-specific directive in the shipped file carries a
    value that appears exactly once, and `render_conf` refuses to
    substitute anything else: a check that silently rendered something
    other than what staging runs proves nothing. The writable paths are
    rendered too — the edge runs as an unprivileged user, so it cannot
    write into /run or /var.
    """
    listen_port = front.free_port()
    shipped = SHIPPED_CONF.read_text()
    conf = front.render_conf(
        shipped,
        {
            "listen 8081;": f"listen {listen_port};",
            "server canvas.internal:3000;": f"server 127.0.0.1:{rails_port};",
            "server 127.0.0.1:8080;": f"server 127.0.0.1:{rust_port};",
            "include /etc/star-edge/enabled.map;": f"include {prefix}/enabled.map;",
            "pid /run/star-edge/nginx.pid;": f"pid {prefix}/nginx.pid;",
            "error_log /var/log/star-edge/error.log;": f"error_log {prefix}/error.log;",
            "access_log /var/log/star-edge/access.log;": (
                f"access_log {prefix}/access.log;"
            ),
            "client_body_temp_path /var/lib/star-edge/body;": (
                f"client_body_temp_path {prefix}/body;"
            ),
            "proxy_temp_path /var/lib/star-edge/proxy;": f"proxy_temp_path {prefix}/proxy;",
            "fastcgi_temp_path /var/lib/star-edge/fastcgi;": (
                f"fastcgi_temp_path {prefix}/fastcgi;"
            ),
            "uwsgi_temp_path /var/lib/star-edge/uwsgi;": f"uwsgi_temp_path {prefix}/uwsgi;",
            "scgi_temp_path /var/lib/star-edge/scgi;": f"scgi_temp_path {prefix}/scgi;",
        },
        SHIPPED_CONF,
    )
    prefix.mkdir(parents=True, exist_ok=True)
    (prefix / "enabled.map").write_text(map_entry(PILOT_PAIR))
    conf_path = prefix / "nginx.conf"
    conf_path.write_text(conf)
    return conf_path, listen_port


# ---------------------------------------------------------------------------
# The proofs
# ---------------------------------------------------------------------------


@dataclasses.dataclass
class Proof:
    name: str
    verdict: str
    detail: str


def load_recording(path: pathlib.Path) -> dict[str, Any]:
    """The recorded Canvas bodies, by identity.

    The recording is what a live Canvas answered for each identity on the
    pilot's path. The check hands it to the stand-in Rails and compares the
    delegated answers with it, so "the student stays on Rails" is a claim
    about the case that belongs to the student.
    """
    if not path.exists():
        raise RuntimeError(
            f"the recorded Canvas cases are missing: {path}. The pilot's "
            "identities are compared with a live Canvas' own answers, and "
            "there is no recording to compare them with."
        )
    recording = json.loads(path.read_text(encoding="utf-8"))
    cases = {case["identity"]: case.get("body") for case in recording.get("cases", [])}
    missing = [name for name in ("pilot", "student", "observer") if name not in cases]
    if missing:
        raise RuntimeError(
            f"the recording holds no case for {', '.join(missing)}: the pilot's "
            "identities cannot be compared with Canvas' own answers"
        )
    return cases


def observe(
    edge_url: str, token: str | None, expected_body: Any = None
) -> Observation:
    """One request through the edge, with the caller's own bearer.

    When a recorded body is expected, the answer's body is compared with it
    right here and the DIFFERENCES are kept — paths and kinds, never a
    value. The body itself is dropped: it never reaches the report, the
    verdict file or a log.
    """
    headers = {"Authorization": f"Bearer {token}"} if token else {}
    request = urllib.request.Request(
        f"{edge_url}{PILOT_PATH}", headers=headers, method="GET"
    )
    RecordingRails.reset()
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            status = response.status
            response_headers = response.headers
            raw = response.read()
    except urllib.error.HTTPError as error:
        status = error.code
        response_headers = error.headers
        raw = error.read()
    differences: tuple[str, ...] = ()
    if expected_body is not None:
        try:
            body = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError):
            differences = ("the answer is not JSON",)
        else:
            differences = tuple(
                cases.differences(expected_body, cases.normalise(body))
            )
    return Observation.from_answer(
        status=status,
        headers=response_headers,
        upstream_hits=RecordingRails.count(),
        upstream_authorization=RecordingRails.last_authorization(),
        body_differences=differences,
    )


def prove_pilot_actor_reaches_rust(edge_url: str, token: str) -> Proof:
    name = "the-pilot-actor-is-answered-by-rust"
    observation = observe(edge_url, token)
    blocked = observation.unobservable()
    if blocked:
        return Proof(name, BLOCKED, blocked)
    reasons = rust_reasons(observation, identity="pilot", freshness="fresh")
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "200, the upstream consulted 0 times, no marker header, identity pilot, "
        "and the port stamped the answer",
    )


def prove_ordinary_caller_is_delegated(
    name: str,
    edge_url: str,
    token: str | None,
    expected_bearer: str = "",
    expected_body: Any = None,
) -> Proof:
    observation = observe(edge_url, token, expected_body)
    blocked = observation.unobservable()
    if blocked:
        return Proof(name, BLOCKED, blocked)
    reasons = rails_reasons(
        observation, identity="delegated", expected_authorization=expected_bearer
    )
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "200, the upstream consulted exactly once, identity delegated, and the "
        "caller's own bearer reached the upstream; the port stamped the answer "
        "and the edge's own routing stamp came after it",
    )


def prove_stale_generation_sends_the_pilot_to_rails(edge_url: str, token: str) -> Proof:
    name = "a-stale-generation-sends-the-pilot-actor-to-rails"
    observation = observe(edge_url, token)
    blocked = observation.unobservable()
    if blocked:
        return Proof(name, BLOCKED, blocked)
    reasons = rails_reasons(observation, identity="pilot", freshness="stale")
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "200, the upstream consulted exactly once, identity pilot, freshness stale",
    )


def prove_revoked_pilot_key_is_refused(edge_url: str, token: str) -> Proof:
    name = "a-revoked-pilot-key-is-refused"
    observation = observe(edge_url, token)
    blocked = observation.unobservable()
    if blocked:
        return Proof(name, BLOCKED, blocked)
    reasons = rails_reasons(
        observation,
        identity="delegated",
        expected_authorization=f"Bearer {token}",
    )
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "200, the upstream consulted exactly once, identity delegated: the "
        "revoked credential resolved to no caller and was refused at once",
    )


def prove_deployment_without_the_gate_says_open(edge_url: str, token: str) -> Proof:
    name = "a-deployment-without-the-gate-says-open"
    observation = observe(edge_url, token)
    blocked = observation.unobservable()
    if blocked:
        return Proof(name, BLOCKED, blocked)
    reasons = rust_reasons(observation, identity="open")
    if reasons:
        return Proof(name, FAIL, "; ".join(reasons))
    return Proof(
        name,
        PASS,
        "with no pilot key configured the port answers as it did before the "
        "gate existed and stamps 'open', so the missing gate is visible in "
        "the traffic rather than silent",
    )


def prove_the_ports_copy_matches_canvas(
    name: str, port_url: str, token: str, expected_body: Any
) -> Proof:
    """The port's own copy, compared with the Canvas answer for this identity.

    The recorded case is what a live Canvas answered for this identity, so
    the port's copy has to answer the same thing. Without this comparison
    the recording proves only what RAILS answers: the delegated answers are
    compared with the stand-in, and the stand-in REPLAYS the recording, so
    a copy that had drifted from Canvas would pass every other proof in
    this file and would be served to the pilot actor all the same.

    The differences are paths and kinds — no value is reported, so a diff
    cannot carry a course name or a uuid into a log.
    """
    status, body = cases.fetch(port_url, token, PILOT_PATH)
    if status != 200:
        return Proof(name, FAIL, f"the port answered {status}, not 200")
    if body is None:
        return Proof(name, FAIL, "the port's answer is not JSON")
    differences = tuple(cases.differences(expected_body, cases.normalise(body)))
    if differences:
        return Proof(name, FAIL, "; ".join(differences))
    return Proof(
        name,
        PASS,
        "the port's own copy answers exactly what Canvas answered for this "
        "identity: the same courses, the same fields and the same enrollment",
    )


# ---------------------------------------------------------------------------
# The run
# ---------------------------------------------------------------------------


def render_report(proofs: list[Proof]) -> str:
    """The report the check prints: one line per proof, then a summary."""
    lines = [
        f"pilot identity: {proof.verdict}  {proof.name} — {proof.detail}"
        for proof in proofs
    ]
    passed = sum(1 for proof in proofs if proof.verdict == PASS)
    failed = sum(1 for proof in proofs if proof.verdict == FAIL)
    blocked = sum(1 for proof in proofs if proof.verdict == BLOCKED)
    lines.append(
        f"pilot identity: {passed} passed, {failed} failed, {blocked} blocked"
    )
    return "\n".join(lines)


def verdict_payload(proofs: list[Proof], code: int) -> dict:
    """The verdict file the CI archives: the proofs and the exit code.

    It carries the verdicts and the evidence strings — and nothing else:
    no DSN, no token, no response body.
    """
    return {
        "check": "pilot_identity",
        "mode": "pilot_identity",
        "exit_code": code,
        "proofs": [dataclasses.asdict(proof) for proof in proofs],
        "summary": {
            "passed": sum(1 for proof in proofs if proof.verdict == PASS),
            "failed": sum(1 for proof in proofs if proof.verdict == FAIL),
            "blocked": sum(1 for proof in proofs if proof.verdict == BLOCKED),
        },
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True)
    parser.add_argument("--database-url", required=True)
    parser.add_argument("--jwt-secret", required=True)
    parser.add_argument("--pilot-token", required=True)
    parser.add_argument("--student-token", required=True)
    parser.add_argument("--observer-token", required=True)
    parser.add_argument("--nginx", default="/usr/sbin/nginx")
    parser.add_argument("--verdict-file", default="")
    parser.add_argument(
        "--cases",
        type=pathlib.Path,
        default=pathlib.Path(__file__).resolve().parent / "pilot_identity_cases.json",
        help="the recorded Canvas cases the delegated answers are compared with",
    )
    args = parser.parse_args(argv)

    proofs: list[Proof] = []

    if psycopg is None:
        print(
            "pilot identity: the check needs psycopg to seed the port's own "
            "access_tokens rows and to age its generation row",
            file=sys.stderr,
        )
        return EXIT_FAILED

    refusal = posture.disposable_refusal(args.database_url)
    if refusal:
        print(f"pilot identity: the check refuses to run: {refusal}", file=sys.stderr)
        return EXIT_FAILED

    root = Path(tempfile.mkdtemp(prefix="pilot-identity-check."))
    ledger: Ledger | None = None
    server = None
    port: Port | None = None
    copy_port: Port | None = None
    edge: front.Edge | None = None
    try:
        ledger = Ledger(args.database_url)
        if not ledger.has_generation_table():
            raise RuntimeError(
                "the port's database has no sync_generations table: the "
                "freshness rule cannot be read, so the deployment cannot be proved"
            )
        missing = ledger.missing_users((PILOT_USER_ID, STUDENT_USER_ID, OBSERVER_USER_ID))
        if missing:
            raise RuntimeError(
                f"the port's database does not know the callers {missing}: the "
                "fixture must be seeded before the gate can be proved"
            )
        ledger.seed_key(PILOT_KEY_ID, PILOT_KEY_NAME, PILOT_API_KEY)
        ledger.seed_key(STUDENT_KEY_ID, "Ordinary key 902", STUDENT_API_KEY)
        ledger.seed_key(OBSERVER_KEY_ID, "Ordinary key 903", OBSERVER_API_KEY)
        ledger.seed_credential(
            PILOT_TOKEN_ID, PILOT_USER_ID, PILOT_KEY_ID, args.pilot_token, args.jwt_secret
        )
        ledger.seed_credential(
            STUDENT_TOKEN_ID, STUDENT_USER_ID, STUDENT_KEY_ID, args.student_token, args.jwt_secret
        )
        ledger.seed_credential(
            OBSERVER_TOKEN_ID,
            OBSERVER_USER_ID,
            OBSERVER_KEY_ID,
            args.observer_token,
            args.jwt_secret,
        )
        ledger.set_fresh(SCOPE)

        # The recorded Canvas cases. The stand-in Rails answers each identity
        # with the body a live Canvas gave that identity, and the proofs
        # compare the delegated answer with it: a delegated caller has to
        # come back with the case that belongs to it.
        recording = load_recording(args.cases)
        RecordingRails.BODIES = {
            args.pilot_token: recording.get("pilot"),
            args.student_token: recording.get("student"),
            args.observer_token: recording.get("observer"),
        }
        RecordingRails.BODIES = {
            bearer: body for bearer, body in RecordingRails.BODIES.items() if body is not None
        }

        rails_port = front.free_port()
        server, _thread = serve_rails(rails_port)
        origin = f"http://127.0.0.1:{rails_port}"

        port = Port(
            binary=args.binary,
            database_url=args.database_url,
            jwt_secret=args.jwt_secret,
            origin=origin,
            pilot_key_id=PILOT_KEY_ID,
        )
        conf_path, edge_port = render_edge(root / "gated", rails_port, port.port)
        edge = front.Edge(args.nginx, root / "gated", conf_path, edge_port)
        edge_url = f"http://127.0.0.1:{edge_port}"

        proofs.append(prove_pilot_actor_reaches_rust(edge_url, args.pilot_token))
        proofs.append(
            prove_ordinary_caller_is_delegated(
                "an-ordinary-student-is-delegated-to-rails",
                edge_url,
                args.student_token,
                f"Bearer {args.student_token}",
                recording.get("student"),
            )
        )
        proofs.append(
            prove_ordinary_caller_is_delegated(
                "an-ordinary-observer-is-delegated-to-rails",
                edge_url,
                args.observer_token,
                f"Bearer {args.observer_token}",
                recording.get("observer"),
            )
        )
        proofs.append(
            prove_ordinary_caller_is_delegated(
                "a-caller-with-no-bearer-is-delegated-to-rails",
                edge_url,
                None,
            )
        )

        # The port's own copy, for every identity the recording holds. The
        # gate hides that copy from an ordinary caller — which is what it is
        # for — so it is read from a port in the posture it had before the
        # gate existed: the port answers what it owns, for every caller,
        # from its own database.
        copy_port = Port(
            binary=args.binary,
            database_url=args.database_url,
            jwt_secret=args.jwt_secret,
            origin=origin,
            pilot_key_id=None,
            historical=True,
        )
        for identity, bearer in (
            ("pilot", args.pilot_token),
            ("student", args.student_token),
            ("observer", args.observer_token),
        ):
            proofs.append(
                prove_the_ports_copy_matches_canvas(
                    f"the-ports-copy-matches-canvas-for-the-{identity}",
                    copy_port.url,
                    bearer,
                    recording.get(identity),
                )
            )
        copy_port.stop()
        copy_port = None

        # A stale generation sends the pilot actor to Rails too, and the
        # verdict still names the CALLER.
        if ledger.expire(SCOPE, BOUND_SECONDS + 60):
            proofs.append(
                prove_stale_generation_sends_the_pilot_to_rails(edge_url, args.pilot_token)
            )
        else:
            proofs.append(
                Proof(
                    "a-stale-generation-sends-the-pilot-actor-to-rails",
                    BLOCKED,
                    "the port's generation row could not be aged: the freshness "
                    "rule cannot be exercised",
                )
            )
        ledger.set_fresh(SCOPE)

        # A revoked pilot key resolves to no caller, so the caller is
        # delegated like anybody else. The port reads the key's state on
        # every request, so no restart is needed.
        ledger.revoke_key(PILOT_KEY_ID)
        proofs.append(prove_revoked_pilot_key_is_refused(edge_url, args.pilot_token))
        ledger.seed_key(PILOT_KEY_ID, PILOT_KEY_NAME, PILOT_API_KEY)

        # A deployment with no pilot credential configured says so.
        edge.stop()
        edge = None
        port.stop()
        port = Port(
            binary=args.binary,
            database_url=args.database_url,
            jwt_secret=args.jwt_secret,
            origin=origin,
            pilot_key_id=None,
        )
        conf_path, edge_port = render_edge(root / "ungated", rails_port, port.port)
        edge = front.Edge(args.nginx, root / "ungated", conf_path, edge_port)
        proofs.append(
            prove_deployment_without_the_gate_says_open(
                f"http://127.0.0.1:{edge_port}", args.pilot_token
            )
        )
    except SystemExit as error:
        # render_conf refuses to substitute a literal that has drifted, and
        # a refusal is not a crash: the shipped configuration and the check
        # have drifted apart, and the check cannot be trusted.
        proofs.append(
            Proof(
                "the-deployment-is-the-shipped-posture",
                BLOCKED,
                f"the shipped front edge configuration drifted from the check: {error}",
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
            with contextlib.suppress(Exception):
                edge.stop()
        if copy_port is not None:
            with contextlib.suppress(Exception):
                copy_port.stop()
        if port is not None:
            with contextlib.suppress(Exception):
                port.stop()
        if server is not None:
            with contextlib.suppress(Exception):
                server.shutdown()
        if ledger is not None:
            # The restore must not hide the report: a failure to put the
            # database back is reported, not raised over the proofs.
            try:
                problems = ledger.restore()
            except Exception as error:  # noqa: BLE001 - the check reports
                problems = [f"the database could not be put back: {error}"]
            ledger.close()
            for problem in problems:
                proofs.append(Proof("the-check-restores-what-it-mutated", FAIL, problem))
        shutil.rmtree(root, ignore_errors=True)

    code = exit_code(proofs)
    print(render_report(proofs))
    if args.verdict_file:
        Path(args.verdict_file).write_text(
            json.dumps(verdict_payload(proofs, code), indent=2) + "\n"
        )
    return code


if __name__ == "__main__":
    raise SystemExit(main())
