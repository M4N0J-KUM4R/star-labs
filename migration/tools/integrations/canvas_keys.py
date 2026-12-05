#!/usr/bin/env python3
"""Read the pinned Canvas' own signing material from the disposable oracle.

Canvas signs two very different things with two very different keys, and
both are needed to exercise the LTI integrations against the oracle:

* `encryption_key` — the HMAC-SHA1 key for access tokens
  (`gems/canvas_security/lib/canvas_security.rb:181-185`). An access token
  row stores only the hash.
* `jwt_encryption_keys` — the HS256 key for the platform's own JWTs, which
  is what the deep linking `data` parameter is signed with
  (`lib/lti/deep_linking_data.rb:41-46`).
* `lti_iss` — the audience every LTI 1.3 state JWT must carry
  (`app/controllers/lti/ims/concerns/deep_linking_services.rb:187`).

All three live in the oracle's `config/security.yml`
(`gems/canvas_security/lib/canvas_security.rb:99-109`). They are read from
the running container at call time and never written to the repository: a
committed key would let anybody mint a Canvas access token, and a committed
`data` JWT key would let anybody forge a deep linking return.

Every value can be overridden by an environment variable, which is how CI
reaches an oracle that is not a local compose project:

    CANVAS_SECURITY_YML   path to a security.yml on disk
    CANVAS_ENCRYPTION_KEY the HMAC-SHA1 access token key
    CANVAS_JWT_KEYS       comma separated HS256 platform keys
    CANVAS_LTI_ISS        the LTI issuer / expected audience

Usage:
    from canvas_keys import oracle_security
    sec = oracle_security()
    sec.jwt_key            # str
    sec.lti_iss            # str
    sec.hmac_access_token  # str
"""

from __future__ import annotations

import os
import subprocess
from dataclasses import dataclass
from pathlib import Path

CONTAINER = os.environ.get("CANVAS_CONTAINER", "canvas-boot-web-1")
SECURITY_YML_IN_CONTAINER = "/usr/src/app/config/security.yml"


@dataclass(frozen=True)
class OracleSecurity:
    """The oracle's own keys, read at call time."""

    encryption_key: str
    jwt_keys: tuple[str, ...]
    lti_iss: str
    environment: str = "production"


def _parse_security_yml(text: str) -> dict:
    """Parse the one `environment:` block of a Canvas security.yml.

    Canvas's file is `environment: {key: value}` with a list for
    `jwt_encryption_keys`. It is read with a two-line parser on purpose:
    PyYAML is not guaranteed to be installed where this runs, and the file
    has exactly one shape.
    """
    out: dict = {}
    env = "production"
    in_env = False
    for raw in text.splitlines():
        if not raw.strip() or raw.strip().startswith("#"):
            continue
        if not raw.startswith((" ", "\t")):
            in_env = False
            key = raw.split(":", 1)[0].strip()
            if key:
                env = key
            if raw.rstrip().endswith(":"):
                in_env = True
                out.setdefault(env, {})
            continue
        if not in_env:
            continue
        stripped = raw.strip()
        if stripped.startswith("- "):
            out[env].setdefault("__list__", []).append(stripped[2:].strip().strip("'\""))
            continue
        if ":" in stripped:
            k, v = stripped.split(":", 1)
            out[env][k.strip()] = v.strip().strip("'\"")
    return out


def _read_security_yml() -> tuple[str, str]:
    """Return (text, environment) of the oracle's security.yml."""
    path = os.environ.get("CANVAS_SECURITY_YML")
    if path and Path(path).is_file():
        text = Path(path).read_text(encoding="utf-8")
    else:
        result = subprocess.run(
            ["docker", "exec", CONTAINER, "cat", SECURITY_YML_IN_CONTAINER],
            capture_output=True, text=True,
        )
        if result.returncode != 0:
            raise SystemExit(
                "canvas_keys: cannot read the oracle's config/security.yml; "
                "set CANVAS_SECURITY_YML or CANVAS_CONTAINER"
            )
        text = result.stdout
    blocks = _parse_security_yml(text)
    for env in ("production", "development", "test"):
        if env in blocks:
            return text, env
    if blocks:
        env = next(iter(blocks))
        return text, env
    raise SystemExit("canvas_keys: no environment block in the oracle's security.yml")


def oracle_security() -> OracleSecurity:
    """The oracle's signing material."""
    text, env = _read_security_yml()
    blocks = _parse_security_yml(text)
    block = blocks.get(env, {})

    encryption_key = os.environ.get("CANVAS_ENCRYPTION_KEY") or block.get("encryption_key")
    if not encryption_key:
        raise SystemExit("canvas_keys: no encryption_key in the oracle's security.yml")

    raw_jwt = os.environ.get("CANVAS_JWT_KEYS")
    if raw_jwt:
        jwt_keys = tuple(k.strip() for k in raw_jwt.split(",") if k.strip())
    else:
        listed = block.get("jwt_encryption_keys") or block.get("__list__") or []
        jwt_keys = tuple(k for k in listed if k)

    lti_iss = os.environ.get("CANVAS_LTI_ISS") or block.get("lti_iss") or ""
    return OracleSecurity(
        encryption_key=encryption_key,
        jwt_keys=jwt_keys,
        lti_iss=lti_iss,
        environment=env,
    )


if __name__ == "__main__":
    sec = oracle_security()
    # The keys are never printed: only their shape is, so a run can be
    # checked without putting a secret in a terminal scrollback.
    print(f"environment       : {sec.environment}")
    print(f"encryption_key    : present ({len(sec.encryption_key)} chars)")
    print(f"jwt_encryption_keys: {len(sec.jwt_keys)} key(s)")
    print(f"lti_iss           : {sec.lti_iss}")
