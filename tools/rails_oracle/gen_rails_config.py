#!/usr/bin/env python3
"""Generate the runner-only Rails config for the disposable Canvas oracle.

The pinned upstream commit tracks ``config/database.yml.example`` and
``config/redis.yml.example``. The real config files are NOT tracked, and this
script never reads a real config file from anywhere: it derives a minimal
production config from the tracked examples plus test-only values that the
disposable PostgreSQL and Redis containers use, matched exactly.

Nothing secret is printed. The password is read from a 0600 file that is
shared with the PostgreSQL container, and it is written only into the
generated config inside the disposable checkout, which is never archived.

Usage:
  gen_rails_config.py --source DIR --password-file FILE \\
                      --host HOST --database NAME --username NAME \\
                      --redis-host HOST
"""
from __future__ import annotations

import argparse
import pathlib
import re
import sys


def fail(message: str) -> None:
    print(f"::error::{message}", file=sys.stderr)
    raise SystemExit(1)


def production_block(example: pathlib.Path) -> str:
    """Return the production section of a tracked upstream example."""
    lines = example.read_text().splitlines()
    block: list[str] = []
    inside = False
    for line in lines:
        if re.match(r"^[A-Za-z_]", line):
            if inside:
                break
            if line.startswith("production:"):
                inside = True
                block.append(line)
            continue
        if inside:
            block.append(line)
    if not inside:
        fail(f"{example} has no production section")
    return "\n".join(block).rstrip() + "\n"


def set_key(block: str, key: str, value: str) -> str:
    """Replace one key inside a YAML block, keeping the upstream shape."""
    pattern = re.compile(rf"^(\s*{re.escape(key)}\s*:).*$", re.MULTILINE)
    if not pattern.search(block):
        fail(f"the pinned production example has no {key} key")
    # A function replacement keeps the value literal: no backreference or
    # escape processing happens on it.
    return pattern.sub(lambda match: f"{match.group(1)} {value}", block, count=1)


def read_env(path: pathlib.Path) -> dict[str, str]:
    values: dict[str, str] = {}
    for line in path.read_text().splitlines():
        if "=" in line:
            key, _, value = line.partition("=")
            values[key.strip()] = value.strip()
    return values


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", required=True, help="the pinned Canvas checkout")
    parser.add_argument("--password-file", required=True, help="0600 file with POSTGRES_PASSWORD")
    parser.add_argument("--host", required=True, help="test-only PostgreSQL host")
    parser.add_argument("--database", required=True, help="test-only database name")
    parser.add_argument("--username", required=True, help="test-only database user")
    parser.add_argument("--redis-host", required=True, help="isolated Redis hostname")
    args = parser.parse_args()

    source = pathlib.Path(args.source)
    db_example = source / "config" / "database.yml.example"
    redis_example = source / "config" / "redis.yml.example"
    for example in (db_example, redis_example):
        if not example.is_file():
            fail(f"the pinned checkout does not track {example}")
    if "redis://" not in redis_example.read_text():
        fail(f"{redis_example} has no redis url to copy the shape from")

    password = read_env(pathlib.Path(args.password_file)).get("POSTGRES_PASSWORD", "")
    if not password:
        fail("the password file has no POSTGRES_PASSWORD")

    block = production_block(db_example)
    block = set_key(block, "database", args.database)
    block = set_key(block, "host", args.host)
    block = set_key(block, "username", args.username)
    block = set_key(block, "password", password)
    (source / "config" / "database.yml").write_text(block)

    # The upstream example keeps its production section commented out, so the
    # Redis config is written from that shape with the isolated hostname.
    (source / "config" / "redis.yml").write_text(
        "production:\n  url:\n    - redis://{host}:6379\n".format(host=args.redis_host)
    )

    print(f"wrote {source / 'config' / 'database.yml'} (production block from the pinned example)")
    print(f"wrote {source / 'config' / 'redis.yml'} (production block, isolated redis host)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
