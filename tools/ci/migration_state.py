#!/usr/bin/env python3
"""Compare the tree's sqlx migrations with the migrations a database has applied.

sqlx records `(version, checksum)` for every migration it applies, and the
checksum is the SHA-384 of the migration file's bytes
(`sqlx-core/src/migrate/migration.rs`). A migration whose file changed after
it was applied is a `VersionMismatch` at the next `MIGRATOR.run()` — the
port cannot start against that database at all.

The nightly's Supabase lane runs the whole suite against one long-lived test
schema, so a migration edited after that schema applied it takes the whole
lane down. This tool says exactly which versions disagree, and can rebuild
the schema so the lane measures the tree instead of a stale database.

Usage:
    DATABASE_URL=postgres://... python3 tools/ci/migration_state.py \
        --migrations migration/crates/star-db/migrations

    ... --reset      # drop and recreate the public schema (a test schema only)

Exit codes:
    0  the database agrees with the tree (or it was reset)
    1  the database disagrees with the tree and --reset was not given
    2  the check could not run
    3  the database cannot hold the port's schema (the lane does not run);
       the schema is left empty, never half-built
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import subprocess
import sys
from pathlib import Path


def checksum(path: Path) -> str:
    """The checksum sqlx records for a file migration: SHA-384 of the bytes."""
    return hashlib.sha384(path.read_bytes()).hexdigest()


def tree_migrations(directory: Path) -> dict[int, tuple[str, str]]:
    """version -> (filename, checksum) for every migration in the tree."""
    out: dict[int, tuple[str, str]] = {}
    for path in sorted(directory.glob("*.sql")):
        number = path.name.split("_", 1)[0]
        if not number.isdigit():
            continue
        out[int(number)] = (path.name, checksum(path))
    return out


def psql(url: str, sql: str) -> str:
    result = subprocess.run(
        ["psql", url, "-v", "ON_ERROR_STOP=1", "-At", "-c", sql],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip() or "psql failed")
    return result.stdout.strip()


def applied_migrations(url: str) -> dict[int, str]:
    """version -> checksum hex for the migrations the database has applied."""
    try:
        rows = psql(
            url,
            "SELECT version, encode(checksum, 'hex') FROM _sqlx_migrations ORDER BY version",
        )
    except RuntimeError as error:
        # A database that has never been migrated has no table; that is an
        # empty history, not a failure.
        if "_sqlx_migrations" in str(error):
            return {}
        raise
    out: dict[int, str] = {}
    for line in rows.splitlines():
        if not line.strip():
            continue
        version, _, digest = line.partition("|")
        out[int(version)] = digest.strip()
    return out


def port_tables(directory: Path) -> list[str]:
    """The tables the tree's migrations create."""
    names: set[str] = set()
    create = re.compile(r"CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?([a-z_][a-z0-9_]*)", re.I)
    for path in sorted(directory.glob("*.sql")):
        for match in create.finditer(path.read_text(encoding="utf-8", errors="ignore")):
            names.add(match.group(1).lower())
    return sorted(names)


def occupied_schemas(url: str, directory: Path) -> list[str]:
    """The schemas the port's tables can be in.

    sqlx resolves an unqualified `CREATE TABLE` against the connection's
    search_path, and Postgres' default is `"$user", public` — so the
    tables land in the schema named after the connecting role, or in
    `public` when that schema does not exist. Those are the two schemas to
    clear.

    The tables themselves are not looked up by name: Supabase's own
    `auth.users` would match, and the lane does not own that schema.
    """
    role = psql(url, "SELECT current_user").strip()
    # The schema that holds the migrations table is the one the port's
    # tables are in — it is not always named after the connecting role
    # (the lane's schema is `star_lms`, and the role that applies the
    # migrations is not `star_lms`).
    candidates = [name for name in (role, "public", tables_schema(url)) if name]
    quoted = ",".join(f"'{name}'" for name in candidates)
    rows = psql(
        url,
        f"SELECT nspname FROM pg_namespace WHERE nspname IN ({quoted}) ORDER BY nspname",
    )
    return [line.strip() for line in rows.splitlines() if line.strip()] or ["public"]


def tables_schema(url: str) -> str:
    """The schema the port's tables live in.

    sqlx resolves an unqualified `CREATE TABLE` against the connection's
    search_path, and Postgres' default search_path is `"$user", public` —
    so the migrations table and the port's tables land in the schema named
    after the connecting role when that schema exists, and in `public`
    otherwise. Dropping `public` alone would leave them all in place, which
    is why the first reset did not take.
    """
    schema = psql(
        url,
        "SELECT n.nspname FROM pg_class c "
        "JOIN pg_namespace n ON n.oid = c.relnamespace "
        "WHERE c.relname = '_sqlx_migrations' AND c.relkind = 'r' LIMIT 1",
    )
    if schema:
        return schema
    schema = psql(
        url,
        "SELECT n.nspname FROM pg_class c "
        "JOIN pg_namespace n ON n.oid = c.relnamespace "
        "WHERE c.relname = 'courses' AND c.relkind = 'r' LIMIT 1",
    )
    return schema or "public"


def apply_migrations(url: str, directory: Path) -> int:
    """Apply the tree's migrations over the schema that is there, and record them.

    The lane's four legs share one database, and the Supabase session pooler
    refuses connections beyond its client ceiling (15). If every leg
    migrated, four legs would hold a connection each while they wait for
    sqlx's advisory lock — and the pooler drops them ("expected to read 5
    bytes, got 0 bytes at EOF"). So the migration happens once, here, and
    the legs find a ready schema.

    The schema is not emptied: the port's migrations are mostly idempotent
    but not entirely — some `CREATE INDEX` statements have no `IF NOT
    EXISTS`, and the extension the trigram index needs lives in a schema
    of its own. So the migrations are applied over what is there, the
    statements that fail because their relation is already there are
    skipped, and any other error fails the run.

    A failure is loud AND leaves the schema empty: the half-built
    result of the failed run is dropped before the error is raised. The
    nightly's Supabase lane stops at the preflight, and no leg — this
    lane's or the still-unwired one on main — replays 0001's plain
    `CREATE INDEX` over tables that exist but indexes that do not, which
    is the 42P07 storm the shard logs recorded on 2026-11-28.

    The `_sqlx_migrations` rows are written with the checksum sqlx computes
    (SHA-384 of the file, `sqlx-core/src/migrate/migration.rs:25`), so the
    legs' `MIGRATOR.run()` validates them and has nothing to do.
    """
    tree = tree_migrations(directory)
    # Migrations whose gin_trgm opclass errors a LATER migration repairs.
    # 0226 hardcodes `public.gin_trgm_ops`; on instances that keep pg_trgm
    # elsewhere (Supabase: `extensions`) those three CREATE INDEX lines fail,
    # and 0276 re-creates the indexes with the opclass of whatever schema
    # actually holds the extension. The old classifier treated any
    # gin_trgm_ops error as a permanent environment incompatibility and
    # stopped the lane — with 0276 in the tree the errors are transient:
    # tolerated here, gone by the end of the window.
    trgm_superseded = any(
        version > 226 and "trgm_opclass" in name
        for version, (name, _) in tree.items()
    )
    for version, (name, _) in sorted(tree.items()):
        path = directory / name
        result = subprocess.run(
            ["psql", url, "-v", "ON_ERROR_STOP=0", "-q", "-f", str(path)],
            capture_output=True,
            text=True,
        )
        errors = [
            line for line in result.stderr.splitlines()
            if "ERROR:" in line and "already exists" not in line
        ]
        if trgm_superseded:
            errors = [
                line for line in errors if "gin_trgm_ops" not in line
            ]
        if errors:
            joined = " | ".join(errors[:5])[:2000]
            # Drop the half-built result before raising: whatever the
            # failure was, the schema the lane measures must never be a
            # partial migration run.
            try:
                reset_schema(url, directory)
            except Exception as reset_error:  # noqa: BLE001
                joined += f" | the half-built schema could not be dropped: {reset_error}"
            if "gin_trgm_ops" in joined:
                # The port's trigram index names `public.gin_trgm_ops`, and the
                # extension has to be in `public` for that to resolve. On
                # Supabase the extensions live in `extensions`, so the
                # extension is already there and `CREATE EXTENSION IF NOT
                # EXISTS` does not move it. The lane cannot migrate the
                # port's schema against this instance — that is an
                # environment incompatibility, not a test failure.
                raise EnvironmentError(
                    "the schema cannot be migrated on this database: the port's "
                    "trigram index needs the pg_trgm extension in `public`, and "
                    "this instance keeps its extensions elsewhere: " + joined
                )
            raise RuntimeError(f"{name}: " + joined)
    psql(
        url,
        "CREATE TABLE IF NOT EXISTS _sqlx_migrations ("
        "version BIGINT PRIMARY KEY,"
        "description TEXT NOT NULL,"
        "installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),"
        "success BOOLEAN NOT NULL,"
        "checksum BYTEA NOT NULL,"
        "execution_time BIGINT NOT NULL)",
    )
    for version, (name, digest) in tree.items():
        description = name.split("_", 1)[1].replace(".sql", "")
        psql(
            url,
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) "
            f"VALUES ({version}, '{description}', true, decode('{digest}', 'hex'), 0) "
            "ON CONFLICT (version) DO UPDATE SET checksum = EXCLUDED.checksum, "
            "success = true, description = EXCLUDED.description",
        )
    return len(tree)


def reset_schema(url: str, directory: Path) -> str:
    """Drop and recreate the schema the port's tables live in.

    It is a test schema: the nightly runs the suite against it and every
    test seeds and tears down its own rows. Supabase's `auth` and `storage`
    schemas are left alone.
    """
    # Nightly compatibility must never drop a shared/default schema. Its
    # caller supplies a run-unique schema name; rebuilding that isolated
    # namespace avoids a single DROP SCHEMA CASCADE transaction acquiring
    # locks for the entire hosted database (and exhausting Supabase's
    # max_locks_per_transaction/shared lock table).
    isolated = os.environ.get("STAR_MIGRATION_SCHEMA", "").strip()
    if isolated:
        if not re.fullmatch(r"star_lms_[0-9]+", isolated):
            raise ValueError("STAR_MIGRATION_SCHEMA must be star_lms_<numeric-run-id>")
        schemas = [isolated]
    else:
        schemas = occupied_schemas(url, directory)
    for name in schemas:
        psql(url, f'DROP SCHEMA IF EXISTS "{name}" CASCADE')
        psql(url, f'CREATE SCHEMA "{name}"')
    return ", ".join(schemas)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--migrations", type=Path, required=True)
    parser.add_argument("--reset", action="store_true",
                        help="rebuild the schema when the database disagrees")
    parser.add_argument("--apply", action="store_true",
                        help="apply the tree's migrations and record them the way "
                             "sqlx does, so the lane's legs find a ready schema "
                             "instead of all migrating at once")
    args = parser.parse_args()

    if not args.migrations.is_dir():
        print(f"migration_state: {args.migrations} is not a directory", file=sys.stderr)
        return 2
    isolated = os.environ.get("STAR_MIGRATION_SCHEMA", "").strip()
    if (args.apply or args.reset) and not isolated:
        print(
            "migration_state: --apply requires STAR_MIGRATION_SCHEMA=star_lms_<numeric-run-id>; "
            "refusing to rebuild a shared/default schema",
            file=sys.stderr,
        )
        return 2
    if (args.apply or args.reset) and not re.fullmatch(r"star_lms_[0-9]+", isolated):
        print(
            "migration_state: STAR_MIGRATION_SCHEMA must be star_lms_<numeric-run-id>",
            file=sys.stderr,
        )
        return 2
    url = os.environ.get("DATABASE_URL", "").strip()
    if not url:
        print("migration_state: DATABASE_URL is not set", file=sys.stderr)
        return 2
    if args.apply or args.reset:
        try:
            actual_schema = psql(url, "SELECT current_schema()")
        except Exception as error:  # noqa: BLE001
            print(f"migration_state: cannot verify the isolated schema: {error}", file=sys.stderr)
            return 2
        if actual_schema != isolated:
            print(
                "migration_state: refusing schema rebuild: current_schema() is "
                f"{actual_schema!r}, expected isolated schema {isolated!r}; "
                "check PGOPTIONS search_path",
                file=sys.stderr,
            )
            return 2

    tree = tree_migrations(args.migrations)
    if not tree:
        print(f"migration_state: no migrations in {args.migrations}", file=sys.stderr)
        return 2

    try:
        applied = applied_migrations(url)
    except Exception as error:  # noqa: BLE001
        print(f"migration_state: cannot read the applied migrations: {error}", file=sys.stderr)
        return 2

    mismatched = sorted(
        version for version, digest in applied.items()
        if version in tree and tree[version][1] != digest
    )
    missing = sorted(set(tree) - set(applied))
    unknown = sorted(set(applied) - set(tree))

    print(f"tree: {len(tree)} migration(s); database: {len(applied)} applied")
    if applied:
        print(f"  the database's tables live in the schema {tables_schema(url)!r}")
    for version in mismatched:
        name, digest = tree[version]
        print(f"  MISMATCH {version} {name}: the file's checksum is {digest[:16]}…, "
              f"the database recorded {applied[version][:16]}…")
    for version in unknown:
        print(f"  UNKNOWN {version}: applied in the database, absent from the tree")
    if missing:
        print(f"  pending: {len(missing)} migration(s) the database has not applied yet "
              f"(first: {missing[0]})")

    if args.apply:
        # The migrations are one-shot (0015 renames a column that a later
        # migration adds), so they cannot be replayed over a schema that has
        # been migrated. The lane wants a known state anyway: the schema is
        # rebuilt, and the migrations are applied to the empty schema.
        print("migration_state: rebuilding the schema so the lane measures the tree")
        try:
            schema = reset_schema(url, args.migrations)
        except Exception as error:  # noqa: BLE001
            print(f"migration_state: the schema could not be rebuilt: {error}", file=sys.stderr)
            return 2
        print(f"migration_state: the schema {schema!r} was rebuilt")
        print("migration_state: applying the tree's migrations")
        try:
            count = apply_migrations(url, args.migrations)
        except EnvironmentError as error:
            print(f"migration_state: {error}", file=sys.stderr)
            return 3
        except Exception as error:  # noqa: BLE001
            print(f"migration_state: the migrations could not be applied: {error}",
                  file=sys.stderr)
            return 2
        print(f"migration_state: {count} migration(s) applied and recorded")
        return 0

    if mismatched or unknown:
        if not args.reset:
            print("migration_state: the database disagrees with the tree", file=sys.stderr)
            return 1
        print("migration_state: rebuilding the schema so the lane measures the tree")
        try:
            schema = reset_schema(url, args.migrations)
        except Exception as error:  # noqa: BLE001
            print(f"migration_state: the schema could not be rebuilt: {error}", file=sys.stderr)
            return 2
        print(f"migration_state: the schema {schema!r} was rebuilt; "
              "the migrations run from scratch")
    if args.apply:
        print("migration_state: applying the tree's migrations")
        try:
            count = apply_migrations(url, args.migrations)
        except EnvironmentError as error:
            print(f"migration_state: {error}", file=sys.stderr)
            return 3
        except Exception as error:  # noqa: BLE001
            print(f"migration_state: the migrations could not be applied: {error}",
                  file=sys.stderr)
            return 2
        print(f"migration_state: {count} migration(s) applied and recorded")
    return 0


if __name__ == "__main__":
    sys.exit(main())
