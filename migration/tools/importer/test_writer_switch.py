#!/usr/bin/env python3
"""Tests for the writer switch and its rollback.

The rehearsal is a database procedure, so these tests run against a real
PostgreSQL when one is reachable and SKIP when it is not: a test that
cannot make a measurement is not a test that passes quietly.

The claims each test proves:

  * the switch fences the old writer, translates the queued jobs to the
    new writer's tag and strand, and records the watermark;
  * the rollback keeps the write that happened DURING the switch -- the
    write a cutover loses;
  * the control: a restore of the old backup WOULD have lost that write,
    which is what makes the rollback a rollback and not a restore;
  * the procedure fails loudly when the writer to fence off is not the
    writer of the entity.
"""

from __future__ import annotations

import os
import pathlib
import sys
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import writers  # noqa: E402
import writer_switch  # noqa: E402
from import_two_tenants import apply_migrations  # noqa: E402

# The database the tests use. It is created and dropped by the test, so
# nothing outside it is touched. The URL comes from the environment so the
# CI job and a local run use the same code path.
TEST_DATABASE_URL = os.environ.get("MIG16_WRITER_SWITCH_DATABASE_URL", "")
TEST_DATABASE_NAME = "mig16_writer_switch_test"


def _connect():
    """A connection to the disposable test database, or None."""
    if not TEST_DATABASE_URL:
        return None
    try:
        import psycopg
    except ImportError:  # pragma: no cover - the runner installs psycopg
        return None
    try:
        with psycopg.connect(TEST_DATABASE_URL, autocommit=True) as conn:
            with conn.cursor() as cur:
                cur.execute("SELECT 1 FROM pg_database WHERE datname = %s",
                            (TEST_DATABASE_NAME,))
                if cur.fetchone():
                    cur.execute(f'DROP DATABASE "{TEST_DATABASE_NAME}"')
                cur.execute(f'CREATE DATABASE "{TEST_DATABASE_NAME}"')
    except Exception:
        return None
    params = psycopg.conninfo.conninfo_to_dict(TEST_DATABASE_URL)
    params["dbname"] = TEST_DATABASE_NAME
    conn = psycopg.connect(psycopg.conninfo.make_conninfo(**params),
                           autocommit=False)
    # the schema the rehearsal runs against is the port's own schema, fed
    # to PostgreSQL the way the importer feeds it.
    apply_migrations(conn)
    conn.commit()
    return conn


def _seed(conn) -> int:
    """One enrollment to switch the writer of.

    The rows are written with the importer's OWN upserts and value
    builders, so the schema's NOT NULL columns and its foreign keys are
    satisfied the way the importer satisfies them -- the test does not
    know the columns and does not have to.
    """
    with conn.cursor() as cur:
        cur.execute(writers.UPSERTS["accounts"],
                    writers.VALUES["accounts"]({
                        "target_id": 1, "name": "Switch Account",
                        "parent_account_id": None, "workflow_state": "active"}))
        for user_id in (1, 2):
            cur.execute(writers.UPSERTS["users"], writers.VALUES["users"]({
                "target_id": user_id, "name": f"Switch User {user_id}",
                "email": f"switch-{user_id}@mig16.invalid",
                "password_hash": "not-a-hash", "role": "student",
                "sortable_name": f"Switch, User {user_id}"}))
        cur.execute(writers.UPSERTS["courses"], writers.VALUES["courses"]({
            "target_id": 1, "name": "Switch Course", "course_code": "SWITCH-1",
            "account_id": 1, "workflow_state": "available"}))
        cur.execute(
            "INSERT INTO enrollments (id, user_id, course_id, role, type, "
            "workflow_state, root_account_id, role_id, course_section_id) "
            "VALUES (1, 1, 1, 'student', 'StudentEnrollment', 'active', 1, "
            "NULL, NULL) RETURNING id")
        row = cur.fetchone()
    conn.commit()
    return row[0]


class WriterSwitchTests(unittest.TestCase):
    """The switch, the write that happens during it, and the rollback."""

    @classmethod
    def setUpClass(cls):
        cls.conn = _connect()
        if cls.conn is None:
            raise unittest.SkipTest(
                "no disposable PostgreSQL: set MIG16_WRITER_SWITCH_DATABASE_URL")

    @classmethod
    def tearDownClass(cls):
        if cls.conn is not None:
            cls.conn.close()

    def setUp(self):
        # A test that failed leaves its transaction aborted, so the next one
        # would fail on a transaction that is not its own. The rollback
        # clears it, and the connection starts clean.
        self.conn.rollback()
        # CASCADE: the schema has tables that reference enrollments, and the
        # test only needs the enrollments and the jobs to be empty. The
        # switch table is emptied too: the writer of an entity is state,
        # and a test must not inherit the state of the test before it.
        writer_switch.create_switch_table(self.conn)
        with self.conn.cursor() as cur:
            cur.execute("TRUNCATE enrollments, jobs RESTART IDENTITY CASCADE")
            cur.execute(f"TRUNCATE {writer_switch.SWITCH_TABLE} "
                        "RESTART IDENTITY CASCADE")
        self.conn.commit()
        self.enrollment_id = _seed(self.conn)
        self.conn.commit()

    def _queue_job(self, tag: str, strand: str) -> int:
        with self.conn.cursor() as cur:
            cur.execute(
                "INSERT INTO jobs (tag, workflow_state, strand, context_type, "
                "context_id) VALUES (%s, 'queued', %s, 'Course', 1) RETURNING id",
                (tag, strand))
            row = cur.fetchone()
        self.conn.commit()
        return row[0]

    def test_the_switch_fences_the_old_writer_and_records_the_watermark(self):
        self._queue_job("rails", "rails:enrollments")
        outcome = writer_switch.switch_writer(
            self.conn, "enrollments", writer_switch.RAILS, writer_switch.RUST,
            ("enrollments",))
        self.assertEqual(outcome["fenced_writer"], writer_switch.RAILS)
        self.assertEqual(outcome["writer"], writer_switch.RUST)
        self.assertEqual(outcome["jobs_translated"], 1)
        self.assertEqual(writer_switch.writer_of(self.conn, "enrollments"),
                         writer_switch.RUST)
        self.assertEqual(outcome["watermark_id"], self.enrollment_id)

    def test_the_queued_job_is_translated_to_the_new_writer(self):
        job_id = self._queue_job("rails", "rails:enrollments")
        writer_switch.switch_writer(
            self.conn, "enrollments", writer_switch.RAILS, writer_switch.RUST,
            ("enrollments",))
        with self.conn.cursor() as cur:
            cur.execute("SELECT tag, strand, workflow_state FROM jobs "
                        "WHERE id = %s", (job_id,))
            tag, strand, state = cur.fetchone()
        # the new worker only runs the jobs that name its tag, so a drained
        # job that keeps the old tag is a job nobody runs.
        self.assertEqual(tag, writer_switch.RUST)
        self.assertEqual(strand, f"{writer_switch.RUST}:enrollments")
        self.assertEqual(state, "queued")

    def test_a_finished_job_is_not_translated(self):
        with self.conn.cursor() as cur:
            cur.execute(
                "INSERT INTO jobs (tag, workflow_state, strand) "
                "VALUES ('rails', 'completed', 'rails:enrollments') RETURNING id")
            job_id = cur.fetchone()[0]
        self.conn.commit()
        writer_switch.switch_writer(
            self.conn, "enrollments", writer_switch.RAILS, writer_switch.RUST,
            ("enrollments",))
        with self.conn.cursor() as cur:
            cur.execute("SELECT tag FROM jobs WHERE id = %s", (job_id,))
            tag = cur.fetchone()[0]
        self.assertEqual(tag, "rails")

    def test_the_rollback_keeps_the_write_that_happened_during_the_switch(self):
        def write_after(conn):
            """A write that lands while the writer is being switched."""
            with conn.cursor() as cur:
                cur.execute(
                    "INSERT INTO enrollments (id, user_id, course_id, role, "
                    "type, workflow_state, root_account_id) "
                    "VALUES (2, 2, 1, 'student', 'StudentEnrollment', "
                    "'active', 1) RETURNING id")
                new_id = cur.fetchone()[0]
            conn.commit()
            return {"table": "enrollments", "id": new_id}

        lines = writer_switch.rehearse_switch(
            self.conn, "enrollments", ("enrollments",),
            old_writer=writer_switch.RAILS, new_writer=writer_switch.RUST,
            write_after=write_after)
        joined = " ".join(lines)
        # the writer is back...
        self.assertEqual(writer_switch.writer_of(self.conn, "enrollments"),
                         writer_switch.RAILS)
        # ... and the write that happened during the switch is still there.
        with self.conn.cursor() as cur:
            cur.execute("SELECT count(*) FROM enrollments")
            self.assertEqual(cur.fetchone()[0], 2)
        self.assertIn("still there", joined)
        # the control: a restore of the old backup would have lost it.
        self.assertIn("not write rollback", joined)

    def test_the_rehearsal_fails_when_the_write_is_lost(self):
        # The procedure has to be able to fail: a rehearsal that cannot
        # fail proves nothing.
        def write_after(conn):
            with conn.cursor() as cur:
                cur.execute(
                    "INSERT INTO enrollments (id, user_id, course_id, role, "
                    "type, workflow_state, root_account_id) "
                    "VALUES (2, 2, 1, 'student', 'StudentEnrollment', "
                    "'active', 1) RETURNING id")
                new_id = cur.fetchone()[0]
            conn.commit()
            return {"table": "enrollments", "id": new_id}

        # The write is made, and then a restore of the old backup throws it
        # away -- which is what a rollback that is really a restore does.
        original = writer_switch.rollback_writer

        def restore_instead(conn, entity, new_writer, old_writer):
            outcome = original(conn, entity, new_writer, old_writer)
            with conn.cursor() as cur:
                cur.execute("DELETE FROM enrollments WHERE id > %s",
                            (outcome["watermark_id"],))
            conn.commit()
            return outcome

        writer_switch.rollback_writer = restore_instead
        try:
            with self.assertRaises(writer_switch.WriterSwitchFailure):
                writer_switch.rehearse_switch(
                    self.conn, "enrollments", ("enrollments",),
                    old_writer=writer_switch.RAILS,
                    new_writer=writer_switch.RUST,
                    write_after=write_after)
        finally:
            writer_switch.rollback_writer = original

    def test_switching_to_the_same_writer_is_refused(self):
        with self.assertRaises(writer_switch.WriterSwitchFailure):
            writer_switch.switch_writer(
                self.conn, "enrollments", writer_switch.RAILS,
                writer_switch.RAILS, ("enrollments",))

    def test_fencing_a_writer_that_does_not_write_the_entity_is_refused(self):
        # The switch names the writer it is about to fence off. When the
        # entity is already written by somebody else, the switch is
        # refused: two writers writing one entity is how a write happens
        # twice.
        writer_switch.switch_writer(
            self.conn, "enrollments", writer_switch.RAILS,
            writer_switch.RUST, ("enrollments",))
        self.conn.commit()
        # the entity is written by RUST now, so a switch that claims to
        # fence RAILS is fencing the wrong writer
        with self.assertRaises(writer_switch.WriterSwitchFailure):
            writer_switch.switch_writer(
                self.conn, "enrollments", writer_switch.RAILS,
                writer_switch.RUST, ("enrollments",))


if __name__ == "__main__":
    unittest.main()
