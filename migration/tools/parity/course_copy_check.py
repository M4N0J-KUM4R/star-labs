#!/usr/bin/env python3
"""Prove the course copy through the binaries the release ships.

A teacher exports a course, imports the archive into a **second course**, and
the second course holds the course's content **and the file bytes**. The
worker is then killed in the middle of a second copy and the job is retried:
the retry applies every effect exactly once, and an unrelated tenant sees
none of it.

What is proved here, and nothing else:

* the copy consumes the archive the **course export already delivered** — no
  second export is built for the copy;
* the second course holds the pages, the assignments and the files of the
  archive, and the bytes of every copied file are the bytes of the archive
  (compared byte for byte, not by name);
* a worker that is **killed** (SIGKILL, a real process death in the middle of
  a real job run) leaves a committed prefix, and the retry of the same job
  completes the copy **without a second page, assignment or file**;
* an unrelated tenant gets no course, no content and no files of the second
  course, and its own rows are unchanged.

Everything is disposable: a scratch database, scratch accounts, scratch
users and scratch courses. Nothing here reads production data and nothing
here prints a credential.

Usage (this is what CI runs):

    DATABASE_URL=postgres://... STAR_JWT_SECRET=... STAR_STORAGE_DIR=... \\
    HTTP_BIN=target/release/star-http WORKER_BIN=target/release/star-worker \\
    MINT_BIN=target/release/mint_token STAR_PORT=18081 \\
    python3 migration/tools/parity/course_copy_check.py

Exit code 0 = every proof held. Exit code 1 = a proof failed; the reason is
printed and the logs of the two binaries are printed with it.
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from dataclasses import dataclass, field

# --- the disposable data ----------------------------------------------------

PREFIX = "course-copy-check"
ACCOUNT_A = "Course Copy Tenant A"
ACCOUNT_B = "Course Copy Tenant B"
SOURCE_NAME = "Course Copy Source"
TARGET_NAME = "Course Copy Target"
RETRY_NAME = "Course Copy Retry Target"
OTHER_NAME = "Other Tenant Course"
PAGE_TITLES = ("Copied page one", "Copied page two")
PAGE_BODIES = ("<p>The body of the first copied page.</p>", "<p>The second body.</p>")
ASSIGNMENT_TITLE = "The copied assignment"
OTHER_FILE_NAME = "other-tenant-handout.txt"
OTHER_FILE_BYTES = b"the other tenant keeps its own handout.\n"

# The pause the worker takes before each copied item. It exists so the kill
# lands between two committed items instead of inside a transaction (the
# worker crate reads STAR_COURSE_COPY_ITEM_PAUSE_MS). It changes when the work
# happens, never what it does.
ITEM_PAUSE_MS = "250"
WORKER_LEASE_SECONDS = "1"
WORKER_POLL_INTERVAL_MS = "200"


class ProofFailed(Exception):
    """A proof did not hold."""


def fail(message: str) -> "ProofFailed":
    raise ProofFailed(message)


# --- the parts that decide what a run means (no database, no process) -------


def archive_entries(archive: bytes) -> dict[str, bytes]:
    """The files of an archive, by their name in the archive."""
    try:
        with zipfile.ZipFile(io.BytesIO(archive)) as opened:
            return {name: opened.read(name) for name in opened.namelist()}
    except (zipfile.BadZipFile, KeyError) as error:
        return fail(f"the archive is not a readable zip: {error}")


def imported_file_name(entry_name: str) -> str:
    """The name the copy gives the file of an archive entry.

    The worker stores the name of the file in the archive with the path
    separators replaced (`migration/crates/star-worker/src/course_copy.rs`).
    """
    return entry_name.replace("/", "_")


def digest(data: bytes) -> str:
    """The MD5 hex digest of the bytes — the digest Canvas stores."""
    return hashlib.md5(data).hexdigest()


@dataclass
class CopiedFile:
    """One file row of a course."""

    id: int
    display_name: str
    md5: str | None
    storage_key: str | None


def copied_files(rows: list[tuple]) -> list[CopiedFile]:
    """The file rows of a course."""
    return [
        CopiedFile(id=row[0], display_name=row[1], md5=row[2], storage_key=row[3])
        for row in rows
    ]


def bytes_problems(
    expected: dict[str, bytes], copied: list[CopiedFile]
) -> list[str]:
    """The problems with the copied files, against the archive's files.

    Every file of the archive must be in the course **once**, and the digest
    of the copy must be the digest of the archive's bytes — a name alone
    proves nothing.
    """
    problems: list[str] = []
    for name, data in expected.items():
        matches = [row for row in copied if row.display_name == name]
        if len(matches) != 1:
            problems.append(
                f"the archive file {name} is in the course {len(matches)} times, once is right"
            )
            continue
        row = matches[0]
        if row.md5 != digest(data):
            problems.append(
                f"the digest of the copy of {name} is not the digest of the archive's bytes"
            )
        if not row.storage_key:
            problems.append(f"the copy of {name} points at no bytes")
    return problems


def duplicate_problems(rows: list[tuple], column: int, what: str) -> list[str]:
    """The duplicated values of a column."""
    seen: dict[str, int] = {}
    for row in rows:
        value = row[column]
        seen[value] = seen.get(value, 0) + 1
    return [
        f"{what} {value!r} is there {count} times"
        for value, count in sorted(seen.items())
        if count > 1
    ]


# --- the live proof ----------------------------------------------------------


@dataclass
class Environment:
    """The binaries and the settings the proof runs against."""

    database_url: str
    jwt_secret: str
    storage_dir: str
    http_bin: str
    worker_bin: str
    mint_bin: str
    port: str
    logs: str = field(default_factory=lambda: tempfile.mkdtemp(prefix="course-copy-check."))

    @property
    def base(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    @property
    def http_log(self) -> str:
        return os.path.join(self.logs, "star-http.log")

    @property
    def worker_log(self) -> str:
        return os.path.join(self.logs, "star-worker.log")

    def worker_env(self) -> dict[str, str]:
        env = dict(os.environ)
        env["DATABASE_URL"] = self.database_url
        env["STAR_STORAGE_BACKEND"] = "local"
        env["STAR_STORAGE_DIR"] = self.storage_dir
        env["STAR_WORKER_POLL_INTERVAL_MS"] = WORKER_POLL_INTERVAL_MS
        env["STAR_WORKER_LEASE_SECONDS"] = WORKER_LEASE_SECONDS
        env["STAR_COURSE_COPY_ITEM_PAUSE_MS"] = ITEM_PAUSE_MS
        env["RUST_LOG"] = "info"
        return env


def read_environment() -> Environment:
    """The settings the proof needs, or a failure that names the missing one."""
    names = (
        "DATABASE_URL",
        "STAR_JWT_SECRET",
        "STAR_STORAGE_DIR",
        "HTTP_BIN",
        "WORKER_BIN",
        "MINT_BIN",
        "STAR_PORT",
    )
    missing = [name for name in names if not os.environ.get(name)]
    if missing:
        fail(f"the proof needs these settings: {', '.join(missing)}")
    return Environment(
        database_url=os.environ["DATABASE_URL"],
        jwt_secret=os.environ["STAR_JWT_SECRET"],
        storage_dir=os.environ["STAR_STORAGE_DIR"],
        http_bin=os.environ["HTTP_BIN"],
        worker_bin=os.environ["WORKER_BIN"],
        mint_bin=os.environ["MINT_BIN"],
        port=os.environ["STAR_PORT"],
    )


def tail(path: str, lines: int = 25) -> str:
    try:
        with open(path, "r", errors="replace") as handle:
            return "".join(handle.readlines()[-lines:])
    except OSError:
        return "(no log)"


def request(
    env: Environment,
    method: str,
    path: str,
    token: str | None = None,
    body: dict | None = None,
) -> tuple[int, bytes]:
    """Answer (status, bytes)."""
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(f"{env.base}{path}", data=data, method=method)
    if token is not None:
        req.add_header("Authorization", f"Bearer {token}")
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=30) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def start_http(env: Environment) -> subprocess.Popen:
    """Start the server and wait until it is healthy."""
    process_env = dict(os.environ)
    process_env["DATABASE_URL"] = env.database_url
    process_env["STAR_JWT_SECRET"] = env.jwt_secret
    process_env["STAR_STORAGE_BACKEND"] = "local"
    process_env["STAR_STORAGE_DIR"] = env.storage_dir
    process_env["STAR_PORT"] = env.port
    process_env["RUST_LOG"] = "info"
    log = open(env.http_log, "wb")
    process = subprocess.Popen(
        [env.http_bin], env=process_env, stdout=log, stderr=subprocess.STDOUT
    )
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        if process.poll() is not None:
            fail(f"star-http exited with {process.returncode} before it was ready")
        try:
            status, body = request(env, "GET", "/health")
            if status == 200 and json.loads(body).get("status") == "ok":
                return process
        except Exception:  # noqa: BLE001 - the server is not up yet
            pass
        time.sleep(0.5)
    fail("star-http did not become healthy in time")


def start_worker(env: Environment, log_name: str = "star-worker.log") -> subprocess.Popen:
    """Start the worker that runs the jobs."""
    log = open(os.path.join(env.logs, log_name), "ab")
    return subprocess.Popen(
        [env.worker_bin], env=env.worker_env(), stdout=log, stderr=subprocess.STDOUT
    )


def wait_for_log(
    env: Environment,
    needle: str,
    process: subprocess.Popen,
    seconds: float,
    log_name: str = "star-worker.log",
) -> None:
    deadline = time.monotonic() + seconds
    path = os.path.join(env.logs, log_name)
    while time.monotonic() < deadline:
        if process.poll() is not None:
            fail(f"the worker exited with {process.returncode} before {needle!r}")
        try:
            with open(path, "r", errors="replace") as handle:
                if needle in handle.read():
                    return
        except OSError:
            pass
        time.sleep(0.25)
    fail(f"the worker never logged {needle!r}")


def mint(env: Environment, user_id: int, role: str) -> str:
    process_env = dict(os.environ)
    process_env["STAR_JWT_SECRET"] = env.jwt_secret
    out = subprocess.run(
        [env.mint_bin, str(user_id), role],
        env=process_env,
        capture_output=True,
        text=True,
        check=False,
    )
    if out.returncode != 0:
        fail(f"mint_token failed: {out.stderr.strip()}")
    return out.stdout.strip()


def query(env: Environment, sql: str, params: tuple = ()) -> list[tuple]:
    """Run a query and return its rows."""
    import psycopg

    with psycopg.connect(env.database_url, autocommit=True) as conn:
        with conn.cursor() as cur:
            cur.execute(sql, params)
            if cur.description is None:
                return []
            return cur.fetchall()


def scalar(env: Environment, sql: str, params: tuple = ()):
    rows = query(env, sql, params)
    if not rows:
        return None
    return rows[0][0]


def seed(env: Environment) -> dict:
    """The disposable rows the proof needs.

    Two accounts — the tenant the teacher belongs to and an unrelated one —
    and the courses, pages, assignments and files of each.
    """
    import psycopg

    with psycopg.connect(env.database_url, autocommit=True) as conn:
        with conn.cursor() as cur:
            cur.execute(
                "INSERT INTO accounts (name) VALUES (%s) RETURNING id", (ACCOUNT_A,)
            )
            account_a = cur.fetchone()[0]
            cur.execute(
                "INSERT INTO accounts (name) VALUES (%s) RETURNING id", (ACCOUNT_B,)
            )
            account_b = cur.fetchone()[0]

            cur.execute(
                "INSERT INTO users (name, email, password_hash, role) "
                "VALUES (%s, %s, 'not-a-real-hash', 'teacher') RETURNING id",
                ("Copy Teacher", f"{PREFIX}-teacher@test.local"),
            )
            teacher = cur.fetchone()[0]
            cur.execute(
                "INSERT INTO users (name, email, password_hash, role) "
                "VALUES (%s, %s, 'not-a-real-hash', 'teacher') RETURNING id",
                ("Other Tenant Teacher", f"{PREFIX}-stranger@test.local"),
            )
            stranger = cur.fetchone()[0]
            cur.execute(
                "INSERT INTO account_users (account_id, user_id, role) VALUES (%s, %s, 'admin')",
                (account_a, teacher),
            )
            cur.execute(
                "INSERT INTO account_users (account_id, user_id, role) VALUES (%s, %s, 'admin')",
                (account_b, stranger),
            )

            def course(name: str, account: int) -> int:
                cur.execute(
                    "INSERT INTO courses (name, course_code, account_id) "
                    "VALUES (%s, %s, %s) RETURNING id",
                    (f"{PREFIX}-{name}", f"{PREFIX}-{name}", account),
                )
                return cur.fetchone()[0]

            source = course(SOURCE_NAME, account_a)
            target = course(TARGET_NAME, account_a)
            retry = course(RETRY_NAME, account_a)
            other = course(OTHER_NAME, account_b)

            cur.execute(
                "INSERT INTO enrollments (user_id, course_id, role) VALUES (%s, %s, 'teacher')",
                (teacher, source),
            )
            cur.execute(
                "INSERT INTO enrollments (user_id, course_id, role) VALUES (%s, %s, 'teacher')",
                (teacher, target),
            )
            cur.execute(
                "INSERT INTO enrollments (user_id, course_id, role) VALUES (%s, %s, 'teacher')",
                (teacher, retry),
            )
            cur.execute(
                "INSERT INTO enrollments (user_id, course_id, role) VALUES (%s, %s, 'teacher')",
                (stranger, other),
            )

            for title, body in zip(PAGE_TITLES, PAGE_BODIES):
                cur.execute(
                    "INSERT INTO pages (course_id, title, body) VALUES (%s, %s, %s)",
                    (source, title, body),
                )
            cur.execute(
                "INSERT INTO assignments (course_id, title, description, points_possible) "
                "VALUES (%s, %s, %s, 10)",
                (source, ASSIGNMENT_TITLE, "The description of the copied assignment."),
            )

            # The other tenant's own data: a page, an assignment and a file with
            # bytes. The proof shows the copy does not touch any of it.
            cur.execute(
                "INSERT INTO pages (course_id, title, body) VALUES (%s, %s, %s)",
                (other, "The other tenant's page", "<p>not yours.</p>"),
            )
            cur.execute(
                "INSERT INTO assignments (course_id, title, points_possible) "
                "VALUES (%s, %s, 5)",
                (other, "The other tenant's assignment"),
            )
            cur.execute(
                "INSERT INTO files (course_id, uploader_id, filename, display_name, "
                "content_type, size, folder, file_state, context_type, context_id, "
                "modified_at, storage_key, md5) "
                "VALUES (%s, %s, %s, %s, 'text/plain', %s, 'unfiled', 'available', "
                "'Course', %s, now(), %s, %s) RETURNING id",
                (
                    other,
                    stranger,
                    OTHER_FILE_NAME,
                    OTHER_FILE_NAME,
                    len(OTHER_FILE_BYTES),
                    other,
                    f"{PREFIX}/other/{OTHER_FILE_NAME}",
                    digest(OTHER_FILE_BYTES),
                ),
            )
            other_file = cur.fetchone()[0]

    # The bytes of the other tenant's file go into the real byte store.
    other_bytes_path = os.path.join(
        env.storage_dir, PREFIX, "other", OTHER_FILE_NAME
    )
    os.makedirs(os.path.dirname(other_bytes_path), exist_ok=True)
    with open(other_bytes_path, "wb") as handle:
        handle.write(OTHER_FILE_BYTES)

    return {
        "account_a": account_a,
        "account_b": account_b,
        "teacher": teacher,
        "stranger": stranger,
        "source": source,
        "target": target,
        "retry": retry,
        "other": other,
        "other_file": other_file,
    }


def other_tenant_snapshot(env: Environment, ids: dict) -> tuple:
    """Everything that belongs to the unrelated tenant."""
    pages = query(
        env,
        "SELECT id, title, body FROM pages WHERE course_id = %s ORDER BY id",
        (ids["other"],),
    )
    assignments = query(
        env,
        "SELECT id, title FROM assignments WHERE course_id = %s ORDER BY id",
        (ids["other"],),
    )
    files = query(
        env,
        "SELECT id, display_name, md5, storage_key FROM files "
        "WHERE course_id = %s ORDER BY id",
        (ids["other"],),
    )
    return (tuple(pages), tuple(assignments), tuple(files))


def wait_for_rows(
    env: Environment, sql: str, params: tuple, seconds: float, what: str
) -> list[tuple]:
    """Wait until a query returns rows."""
    deadline = time.monotonic() + seconds
    rows: list[tuple] = []
    while time.monotonic() < deadline:
        rows = query(env, sql, params)
        if rows:
            return rows
        time.sleep(0.2)
    fail(f"the worker did not produce {what} in time")


def wait_for_migration(env: Environment, migration_id: int, seconds: float = 120.0) -> str:
    """Wait until the migration row reaches a state, and return it."""
    deadline = time.monotonic() + seconds
    state = None
    while time.monotonic() < deadline:
        state = scalar(
            env,
            "SELECT workflow_state FROM content_migrations WHERE id = %s",
            (migration_id,),
        )
        if state in ("imported", "failed"):
            return state
        time.sleep(0.2)
    fail(f"the content migration {migration_id} stayed in {state!r}")


def course_file_rows(env: Environment, course_id: int) -> list[tuple]:
    return query(
        env,
        "SELECT id, display_name, md5, storage_key FROM files "
        "WHERE course_id = %s AND workflow_state <> 'deleted' ORDER BY id",
        (course_id,),
    )


def course_page_rows(env: Environment, course_id: int) -> list[tuple]:
    return query(
        env,
        "SELECT id, title, body FROM pages "
        "WHERE course_id = %s AND workflow_state <> 'deleted' ORDER BY id",
        (course_id,),
    )


def course_assignment_rows(env: Environment, course_id: int) -> list[tuple]:
    return query(
        env,
        "SELECT id, title, description FROM assignments WHERE course_id = %s ORDER BY id",
        (course_id,),
    )


def request_export(env: Environment, token: str, course: int) -> int:
    """The request that queues the export of the course."""
    status, body = request(
        env,
        "POST",
        f"/api/v1/courses/{course}/content_exports",
        token=token,
        body={"export_type": "common_cartridge"},
    )
    if status != 200:
        fail(f"the export request answered {status}: {body[:400]!r}")
    export_id = json.loads(body).get("id")
    if not export_id:
        fail(f"the export request returned no export id: {body[:400]!r}")
    return export_id


def request_copy(
    env: Environment, token: str, target: int, source: int, export_id: int
) -> int:
    """The request that queues the copy of the source course into the target."""
    status, body = request(
        env,
        "POST",
        f"/api/v1/courses/{target}/content_migrations",
        token=token,
        body={
            "migration_type": "course_copy_importer",
            "settings": {
                "source_course_id": source,
                "source_export_id": export_id,
            },
        },
    )
    if status != 200:
        fail(f"the copy request answered {status}: {body[:400]!r}")
    migration_id = json.loads(body).get("id")
    if not migration_id:
        fail(f"the copy request returned no migration id: {body[:400]!r}")
    return migration_id


def download(env: Environment, token: str, file_id: int) -> tuple[int, bytes]:
    return request(env, "GET", f"/api/v1/files/{file_id}/download", token=token)


def assert_content_and_bytes(
    env: Environment,
    token: str,
    course: int,
    entries: dict[str, bytes],
    archive: bytes,
) -> None:
    """The content and the bytes are in the course."""
    pages = course_page_rows(env, course)
    titles = [row[1] for row in pages]
    for title in PAGE_TITLES:
        if title not in titles:
            fail(f"the page {title!r} is not in the copied course: {titles}")
    bodies = {row[1]: row[2] for row in pages}
    for title, body in zip(PAGE_TITLES, PAGE_BODIES):
        if bodies.get(title) != body:
            fail(f"the body of the page {title!r} is not the body of the source page")

    assignments = course_assignment_rows(env, course)
    if len(assignments) != 1 or assignments[0][1] != ASSIGNMENT_TITLE:
        fail(f"the assignment is not in the copied course: {assignments}")

    copied = copied_files(course_file_rows(env, course))
    problems = bytes_problems(entries, copied)
    if problems:
        fail("; ".join(problems))

    # The archive itself is in the course, byte for byte.
    archive_rows = [
        row for row in copied if row.md5 == digest(archive)
    ]
    if len(archive_rows) != 1:
        fail(f"the archive is in the copied course {len(archive_rows)} times, once is right")
    status, body = download(env, token, archive_rows[0].id)
    if status != 200:
        fail(f"the copied archive answered {status} on the download")
    if body != archive:
        fail("the copied archive is not byte for byte the delivered archive")

    # The bytes of every copied file are the bytes of the archive's file.
    for name, data in entries.items():
        row = next(row for row in copied if row.display_name == name)
        status, body = download(env, token, row.id)
        if status != 200:
            fail(f"the copy of {name} answered {status} on the download")
        if body != data:
            fail(f"the bytes of the copy of {name} are not the bytes of the archive")


def assert_tenant_isolation(
    env: Environment, stranger_token: str, ids: dict, target: int, target_name: str
) -> None:
    """The unrelated tenant sees nothing of the copied course."""
    status, body = request(env, "GET", f"/api/v1/courses/{target}", token=stranger_token)
    if status == 200:
        fail("the unrelated tenant may read the copied course")
    if target_name.encode() in body:
        fail("the unrelated tenant sees the name of the copied course")

    for path in (
        f"/api/v1/courses/{target}/pages",
        f"/api/v1/courses/{target}/assignments",
        f"/api/v1/courses/{target}/files",
    ):
        status, _ = request(env, "GET", path, token=stranger_token)
        if status != 403:
            fail(f"the unrelated tenant got {status} on {path}, not 403")

    for row in course_file_rows(env, target):
        status, _ = download(env, stranger_token, row[0])
        if status != 403:
            fail(f"the unrelated tenant got {status} on the download of file {row[0]}")

    # The other tenant's own file is still readable by the other tenant and
    # still holds its bytes.
    status, body = download(env, stranger_token, ids["other_file"])
    if status != 200:
        fail(f"the other tenant may not read its own file: {status}")
    if body != OTHER_FILE_BYTES:
        fail("the other tenant's own file lost its bytes")


def kill_worker_mid_copy(
    env: Environment, worker: subprocess.Popen, migration_id: int, course: int
) -> tuple[int, int]:
    """Kill the worker while it runs the copy.

    The worker is killed with SIGKILL while it holds the job: the job row
    stays locked, the copy stays half done, and the process is really dead.

    Returns the number of pages the interrupted copy had applied and the
    number of pages the copy had to apply.
    """
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        if worker.poll() is not None:
            fail(
                "the worker exited with "
                f"{worker.returncode} before the copy could be interrupted"
            )
        pages = course_page_rows(env, course)
        job = query(
            env,
            "SELECT workflow_state, locked_by FROM delayed_jobs "
            "WHERE handler LIKE %s ORDER BY id DESC LIMIT 1",
            (f"%\"content_migration_id\":{migration_id}%",),
        )
        if pages and job and job[0][1]:
            break
        time.sleep(0.05)
    else:
        fail("the worker never started the copy")

    applied = len(course_page_rows(env, course))
    os.kill(worker.pid, signal.SIGKILL)
    worker.wait(timeout=30)
    if worker.returncode != -signal.SIGKILL:
        fail(f"the worker did not die of SIGKILL: {worker.returncode}")

    # The job row is still locked: the run was interrupted, not finished.
    job = query(
        env,
        "SELECT workflow_state, locked_by FROM delayed_jobs "
        "WHERE handler LIKE %s ORDER BY id DESC LIMIT 1",
        (f"%\"content_migration_id\":{migration_id}%",),
    )
    if not job or not job[0][1]:
        fail("the killed worker's job row was not left locked")

    state = scalar(
        env, "SELECT workflow_state FROM content_migrations WHERE id = %s", (migration_id,)
    )
    if state == "imported":
        fail("the interrupted copy was marked imported")
    return applied, len(PAGE_TITLES)


def assert_no_duplicates(env: Environment, course: int, entries: dict[str, bytes]) -> None:
    """Every effect of the copy happened exactly once."""
    pages = course_page_rows(env, course)
    if len(pages) != len(PAGE_TITLES):
        fail(f"the retried copy holds {len(pages)} pages, {len(PAGE_TITLES)} is right")
    problems = duplicate_problems(pages, 1, "the page title")
    if problems:
        fail("; ".join(problems))

    assignments = course_assignment_rows(env, course)
    if len(assignments) != 1:
        fail(f"the retried copy holds {len(assignments)} assignments, one is right")
    problems = duplicate_problems(assignments, 1, "the assignment title")
    if problems:
        fail("; ".join(problems))

    rows = course_file_rows(env, course)
    if len(rows) != len(entries) + 1:
        fail(
            f"the retried copy holds {len(rows)} files, "
            f"{len(entries) + 1} is right (the archive's files and the archive)"
        )
    problems = duplicate_problems(rows, 1, "the file name")
    if problems:
        fail("; ".join(problems))
    problems = bytes_problems(entries, copied_files(rows))
    if problems:
        fail("; ".join(problems))


def main() -> int:
    env = read_environment()
    http = None
    worker = None
    try:
        http = start_http(env)
        print(f"course copy check: seeding {env.database_url.split('@')[-1]}")
        ids = seed(env)
        teacher_token = mint(env, ids["teacher"], "teacher")
        stranger_token = mint(env, ids["stranger"], "teacher")
        before = other_tenant_snapshot(env, ids)

        # --- the delivered archive ------------------------------------------------
        export_id = request_export(env, teacher_token, ids["source"])
        print(f"course copy check: the export request queued export {export_id}")

        worker = start_worker(env)
        wait_for_log(env, "worker started", worker, 60.0)

        archive_row = wait_for_rows(
            env,
            "SELECT id, filename FROM files WHERE course_id = %s "
            "AND filename LIKE 'course_%%_export_%%.zip' ORDER BY id",
            (ids["source"],),
            120.0,
            "the archive of the export",
        )[0]
        archive_file_id, archive_name = archive_row
        # The export row is finished only when the worker says so; the copy
        # needs a finished export.
        deadline = time.monotonic() + 120
        while True:
            state = scalar(
                env,
                "SELECT workflow_state FROM content_exports WHERE id = %s",
                (export_id,),
            )
            if state == "exported":
                break
            if time.monotonic() > deadline:
                fail(f"the content export {export_id} stayed in {state!r}")
            time.sleep(0.2)
        status, archive = download(env, teacher_token, archive_file_id)
        if status != 200:
            fail(f"the archive answered {status} on the download")
        entries = archive_entries(archive)
        if "course_content.json" not in entries:
            fail(f"the archive holds no course content: {sorted(entries)}")
        print(
            f"course copy check: the delivered archive {archive_name} "
            f"holds {len(entries)} files"
        )

        # --- the copy into the second course -------------------------------------
        migration_id = request_copy(
            env, teacher_token, ids["target"], ids["source"], export_id
        )
        print(f"course copy check: the copy request queued migration {migration_id}")
        state = wait_for_migration(env, migration_id)
        if state != "imported":
            fail(f"the copy ended in {state!r}")
        assert_content_and_bytes(
            env, teacher_token, ids["target"], entries, archive
        )
        print(
            "course copy check: the second course holds the content and the "
            "bytes of the archive"
        )

        # --- the unrelated tenant -------------------------------------------------
        assert_tenant_isolation(
            env, stranger_token, ids, ids["target"], f"{PREFIX}-{TARGET_NAME}"
        )
        after = other_tenant_snapshot(env, ids)
        if before != after:
            fail("the unrelated tenant's own rows changed")
        print(
            "course copy check: the unrelated tenant sees nothing and keeps its own data"
        )

        # --- the kill and the retry -----------------------------------------------
        retry_migration = request_copy(
            env, teacher_token, ids["retry"], ids["source"], export_id
        )
        applied, wanted = kill_worker_mid_copy(env, worker, retry_migration, ids["retry"])
        print(
            f"course copy check: the worker was killed after {applied} of {wanted} pages"
        )
        worker = start_worker(env, "star-worker-retry.log")
        wait_for_log(env, "worker started", worker, 60.0, "star-worker-retry.log")
        state = wait_for_migration(env, retry_migration)
        if state != "imported":
            fail(f"the retried copy ended in {state!r}")
        assert_no_duplicates(env, ids["retry"], entries)
        print("course copy check: the retry applied every effect exactly once")

        # The unrelated tenant still sees nothing of the retried course.
        assert_tenant_isolation(
            env, stranger_token, ids, ids["retry"], f"{PREFIX}-{RETRY_NAME}"
        )
        after = other_tenant_snapshot(env, ids)
        if before != after:
            fail("the unrelated tenant's own rows changed")

        print("course copy check: measured — the copy holds the bytes, and the retry holds once")
        return 0
    except ProofFailed as error:
        print(f"::error::course copy check: {error}")
        print("--- star-http ---")
        print(tail(env.http_log))
        print("--- star-worker ---")
        print(tail(env.worker_log))
        return 1
    finally:
        for process in (worker, http):
            if process is not None and process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()


if __name__ == "__main__":
    sys.exit(main())
