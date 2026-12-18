#!/usr/bin/env python3
"""Talking to the disposable Canvas oracle.

The oracle runs as a docker compose project next to the repository
(`canvas-boot/`). This module finds that project, runs SQL against its
database, and reads Canvas' own encryption key - the three things the tools
that mint credentials and dump the replay seed need.

The compose project is looked up rather than hard-coded, because the
repository may be checked out as a worktree: the path from the tool file to
the workspace root is not the same in every checkout.
"""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

COMPOSE_NAME = "canvas-boot"
CONTAINER = os.environ.get("CANVAS_CONTAINER", "canvas-boot-web-1")
DB = os.environ.get("CANVAS_DB", "canvas_production")
DB_USER = os.environ.get("CANVAS_DB_USER", "canvas")


def find_compose() -> Path:
    """The oracle's compose file.

    `CANVAS_COMPOSE` wins. Otherwise the tool walks up from its own
    directory and from the working directory looking for the compose
    project, so a worktree checkout finds the same oracle as the main one.
    """
    env = os.environ.get("CANVAS_COMPOSE")
    if env:
        return Path(env)
    here = Path(__file__).resolve()
    starts = list(here.parents)[:8] + [Path.cwd().resolve()] + list(Path.cwd().resolve().parents)[:6]
    for start in starts:
        candidate = start / COMPOSE_NAME / "docker-compose.yml"
        if candidate.is_file():
            return candidate
    raise SystemExit(
        f"oracle_tool: cannot find {COMPOSE_NAME}/docker-compose.yml; "
        "set CANVAS_COMPOSE to the oracle's compose file"
    )


def psql(sql: str, compose: Path | None = None) -> str:
    """Run SQL against the oracle's database and return its output.

    `ORACLE_PSQL_COMMAND` names the command that reaches the database, with
    `{sql}` where the query goes. CI has no compose project - the oracle runs
    as a container on a private network - so the command is supplied there.
    """
    command = os.environ.get("ORACLE_PSQL_COMMAND")
    if command:
        argv = [part.replace("{sql}", sql) for part in command.split()]
        result = subprocess.run(argv, capture_output=True, text=True)
    else:
        compose = compose or find_compose()
        result = subprocess.run(
            ["docker", "compose", "-f", str(compose), "exec", "-T", "postgres",
             "psql", "-U", DB_USER, "-d", DB, "-At", "-c", sql],
            capture_output=True, text=True,
        )
    if result.returncode != 0:
        raise SystemExit(f"oracle_tool: psql failed: {result.stderr.strip()}")
    return result.stdout.strip()


def encryption_key() -> str:
    """`Canvas::Security.encryption_key` from the oracle's own config.

    Canvas hashes an access token with it
    (`gems/canvas_security/lib/canvas_security.rb:181-185`), so a token row
    written with this key is the row Canvas finds.
    """
    env = os.environ.get("CANVAS_ENCRYPTION_KEY")
    if env:
        return env.strip()
    result = subprocess.run(
        ["docker", "exec", CONTAINER, "cat", "/usr/src/app/config/security.yml"],
        capture_output=True, text=True,
    )
    if result.returncode != 0:
        raise SystemExit(
            "oracle_tool: cannot read the oracle's config/security.yml; "
            "set CANVAS_ENCRYPTION_KEY"
        )
    for line in result.stdout.splitlines():
        stripped = line.strip()
        if stripped.startswith("encryption_key:"):
            return stripped.split(":", 1)[1].strip()
    raise SystemExit("oracle_tool: no encryption_key in the oracle's security.yml")
