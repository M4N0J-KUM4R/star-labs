#!/usr/bin/env python3
"""The pilot posture check's own logic, and the agreement the deployment needs.

The check itself proves the deployment against the real binary, the real
edge and a real database. What lives here is the part that decides what a
run means, and the part that keeps the three descriptions of the deployment
from drifting apart:

* the **unit** (`infra/star-lms-pilot.service`) states the posture;
* the **documentation** (`docs/production-cutover.md`) states the same
  posture, in the same words, and no longer describes the old one;
* the **check** reads the posture out of the unit and runs it, so the
  deployment that is proved is the deployment that is shipped.

Nothing here opens a socket, starts a process or touches a database.
"""

from __future__ import annotations

import pathlib
import sys
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import pilot_posture_check as check  # noqa: E402
import seed_replay_db  # noqa: E402

REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]
UNIT_PATH = REPO_ROOT / "infra" / "star-lms-pilot.service"
DOC_PATH = REPO_ROOT / "docs" / "production-cutover.md"
FRESHNESS_DOC_PATH = REPO_ROOT / "docs" / "edge-freshness.md"
CONF_PATH = REPO_ROOT / "infra" / "star-edge" / "nginx.conf"
MAP_PATH = REPO_ROOT / "infra" / "star-edge" / "enabled.map"


class TheShippedUnit(unittest.TestCase):
    """The unit states the pilot posture, and states no secret."""

    def setUp(self) -> None:
        self.text = UNIT_PATH.read_text()
        self.values = check.unit_environment(self.text)

    def test_the_unit_states_the_pilot_posture(self) -> None:
        posture = check.posture_from_unit(self.text, UNIT_PATH)
        self.assertEqual(posture.mode, "rails-default")
        self.assertEqual(posture.pair, "GET /api/v1/courses")
        self.assertEqual(posture.origin, "http://canvas.internal:3000")
        self.assertEqual(posture.scope, "default")
        self.assertEqual(posture.bound_seconds, 30)

    def test_the_unit_quotes_the_route_value(self) -> None:
        # systemd splits an UNQUOTED `Environment=` assignment at the
        # whitespace: `Environment=NAME=value with spaces` is two words,
        # and the second one is not an assignment systemd reads, so the
        # service would receive `GET` and never the path. The quotes are
        # therefore part of the value, not decoration.
        self.assertIn(
            'Environment="STAR_EDGE_RUST_ROUTES=GET /api/v1/courses"', self.text
        )
        self.assertNotIn(
            "\nEnvironment=STAR_EDGE_RUST_ROUTES=GET /api/v1/courses", self.text
        )

    def test_the_unit_states_no_secret(self) -> None:
        for name in ("DATABASE_URL", "STAR_JWT_SECRET"):
            self.assertNotIn(name, self.values)
        self.assertIn("EnvironmentFile=/etc/star-lms/star-lms.env", self.text)

    def test_the_unit_refuses_to_start_without_the_posture(self) -> None:
        # The binary falls back to its built-in scope and bound when the
        # freshness variables are absent, so the unit has to refuse to
        # start without them.
        self.assertIn("ExecStartPre=", self.text)
        for name in check.POSTURE_VARS:
            self.assertIn(name, self.text)

    def test_the_unit_and_the_edge_name_the_same_rails(self) -> None:
        posture = check.posture_from_unit(self.text, UNIT_PATH)
        authority = check.edge_rails_authority(CONF_PATH.read_text())
        self.assertEqual(check.origin_authority(posture.origin), authority)

    def test_the_posture_is_complete(self) -> None:
        for name in check.POSTURE_VARS:
            self.assertTrue(self.values.get(name), f"{name} is not stated")


class TheCheckAgreesWithTheUnit(unittest.TestCase):
    """The check's constants and the unit's posture are the same posture."""

    def test_the_constants_match_the_unit(self) -> None:
        posture = check.posture_from_unit(UNIT_PATH.read_text(), UNIT_PATH)
        self.assertEqual(check.PILOT_MODE, posture.mode)
        self.assertEqual(check.PILOT_PAIR, posture.pair)
        self.assertEqual(check.PILOT_ORIGIN, posture.origin)
        self.assertEqual(check.PILOT_SCOPE, posture.scope)
        self.assertEqual(check.PILOT_BOUND_SECONDS, posture.bound_seconds)

    def test_the_environment_the_check_starts_is_the_unit_s_own(self) -> None:
        posture = check.posture_from_unit(UNIT_PATH.read_text(), UNIT_PATH)
        environment = posture.environment()
        self.assertEqual(environment["STAR_EDGE_MODE"], "rails-default")
        self.assertEqual(environment["STAR_EDGE_RUST_ROUTES"], "GET /api/v1/courses")
        self.assertEqual(
            environment["STAR_CANVAS_ORIGIN"], "http://canvas.internal:3000"
        )
        self.assertEqual(environment["STAR_EDGE_FRESHNESS_SCOPE"], "default")
        self.assertEqual(environment["STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS"], "30")

    def test_the_allowlist_entry_admits_one_shape(self) -> None:
        entry = check.map_entry("GET /api/v1/courses")
        self.assertEqual(entry, '"~^GET /api/v1/courses$" star_edge_rust;\n')
        # The entry is anchored, so a query string is a different key and
        # does not match it.
        import re

        # The entry is nginx's `~` regex: the leading `~` is nginx's flag,
        # not part of the pattern.
        pattern = re.compile(entry.split('"')[1][1:])
        self.assertTrue(pattern.search("GET /api/v1/courses"))
        self.assertIsNone(pattern.search("GET /api/v1/courses?per_page=2"))


class TheDocumentationAgreesWithTheUnit(unittest.TestCase):
    """The runbook states the posture the unit states, and not the old one."""

    def setUp(self) -> None:
        self.doc = DOC_PATH.read_text()

    def test_the_documentation_states_every_posture_variable(self) -> None:
        for name in check.POSTURE_VARS:
            value = check.unit_environment(UNIT_PATH.read_text())[name]
            self.assertIn(f"{name}={value}", self.doc)

    def test_the_documentation_names_the_unit_and_the_check(self) -> None:
        self.assertIn("infra/star-lms-pilot.service", self.doc)
        self.assertIn("migration/tools/parity/pilot_posture_check.py", self.doc)

    def test_the_documentation_states_the_caller_bearer_rule(self) -> None:
        self.assertIn("access_tokens", self.doc)
        self.assertIn("forwards", self.doc)

    def test_the_documentation_no_longer_describes_the_old_posture(self) -> None:
        for sentence in (
            "runs in its historical posture",
            "no `STAR_EDGE_MODE`, no `STAR_CANVAS_ORIGIN`",
            "the two are alternatives, not layers",
            "run one or the other, never both",
            "The front edge is the only decider",
            "none of the variables above",
        ):
            self.assertNotIn(sentence, self.doc)

    def test_the_freshness_document_no_longer_says_the_postures_are_alternatives(
        self,
    ) -> None:
        self.assertNotIn(
            "The two postures are alternatives, never both",
            FRESHNESS_DOC_PATH.read_text(),
        )

    def test_the_documentation_says_which_traffic_stays_on_rails(self) -> None:
        self.assertIn("stays on Rails", self.doc)
        self.assertIn("?per_page=2", self.doc)


class TheShippedSwitch(unittest.TestCase):
    """The repository ships the switch OFF, and the narrowed rule."""

    def test_the_shipped_allowlist_enables_nothing(self) -> None:
        entries = [
            line.strip()
            for line in MAP_PATH.read_text().splitlines()
            if line.strip() and not line.strip().startswith("#")
        ]
        self.assertEqual(entries, [])

    def test_the_shipped_edge_key_carries_the_query_string(self) -> None:
        conf = CONF_PATH.read_text()
        self.assertIn('map "$request_method $uri$is_args$args"', conf)
        self.assertNotIn('map "$request_method $uri" ', conf)


class ThePureLogic(unittest.TestCase):
    """The helpers that decide what a run means."""

    def test_the_unit_environment_ignores_the_other_directives(self) -> None:
        values = check.unit_environment(
            "[Service]\n"
            "EnvironmentFile=/etc/star-lms/star-lms.env\n"
            "Environment=STAR_EDGE_MODE=rails-default\n"
            "# Environment=STAR_JWT_SECRET=commented\n"
        )
        self.assertEqual(values, {"STAR_EDGE_MODE": "rails-default"})

    def test_an_incomplete_unit_is_refused(self) -> None:
        with self.assertRaises(ValueError):
            check.posture_from_unit(
                "[Service]\nEnvironment=STAR_EDGE_MODE=rails-default\n", UNIT_PATH
            )

    def test_a_unit_with_a_secret_is_refused(self) -> None:
        text = "\n".join(
            [
                "Environment=STAR_EDGE_MODE=rails-default",
                'Environment="STAR_EDGE_RUST_ROUTES=GET /api/v1/courses"',
                "Environment=STAR_CANVAS_ORIGIN=http://canvas.internal:3000",
                "Environment=STAR_EDGE_FRESHNESS_SCOPE=default",
                "Environment=STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS=30",
                "Environment=STAR_JWT_SECRET=not-a-real-secret",
            ]
        )
        with self.assertRaises(ValueError):
            check.posture_from_unit(text, UNIT_PATH)

    def test_a_bound_that_is_not_a_number_is_refused(self) -> None:
        text = "\n".join(
            [
                "Environment=STAR_EDGE_MODE=rails-default",
                'Environment="STAR_EDGE_RUST_ROUTES=GET /api/v1/courses"',
                "Environment=STAR_CANVAS_ORIGIN=http://canvas.internal:3000",
                "Environment=STAR_EDGE_FRESHNESS_SCOPE=default",
                "Environment=STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS=soon",
            ]
        )
        with self.assertRaises(ValueError):
            check.posture_from_unit(text, UNIT_PATH)

    def test_the_token_hash_is_the_hash_the_port_looks_up(self) -> None:
        # The port hashes the token with HMAC-SHA1 and the app secret
        # (star-auth/src/access_token.rs:40); the seed hashes it the same
        # way. A row seeded with another hash is a row the port cannot
        # find, and the caller would be answered with a 401.
        self.assertEqual(
            check.hash_token("a-token", "a-secret"),
            seed_replay_db.hmac_sha1("a-token", "a-secret"),
        )

    def test_the_origin_authority_is_the_host_and_the_port(self) -> None:
        self.assertEqual(
            check.origin_authority("http://canvas.internal:3000"),
            "canvas.internal:3000",
        )
        self.assertEqual(
            check.origin_authority("https://canvas.internal:3000/"),
            "canvas.internal:3000",
        )

    def test_the_edge_authority_is_the_upstream_it_names(self) -> None:
        self.assertEqual(
            check.edge_rails_authority(CONF_PATH.read_text()),
            "canvas.internal:3000",
        )

    def test_a_database_that_does_not_look_disposable_is_refused(self) -> None:
        refusal = check.disposable_refusal(
            "postgres://canvas:canvas@localhost:5432/canvas_live",
            {check.DISPOSABLE_ACK_ENV: "1"},
        )
        self.assertIsNotNone(refusal)
        self.assertIsNone(
            check.disposable_refusal(
                "postgres://canvas:canvas@localhost:5432/canvas_replay",
                {check.DISPOSABLE_ACK_ENV: "1"},
            )
        )

    def test_a_database_without_the_acknowledgement_is_refused(self) -> None:
        refusal = check.disposable_refusal(
            "postgres://canvas:canvas@localhost:5432/canvas_replay", {}
        )
        self.assertIsNotNone(refusal)
        self.assertIn(check.DISPOSABLE_ACK_ENV, refusal)

    def test_the_body_shape_and_the_stand_in_s_path(self) -> None:
        self.assertEqual(check.body_shape("[]"), "array")
        self.assertEqual(check.body_shape("{}"), "object")
        self.assertEqual(check.body_shape("7"), "scalar")
        self.assertEqual(check.body_shape("not json"), "unparseable")
        self.assertEqual(
            check.stand_in_path('{"backend": "rails", "path": "/api/v1/courses"}'),
            "/api/v1/courses",
        )
        self.assertIsNone(check.stand_in_path("[]"))


class TheUnitIsReadTheWaySystemdReadsIt(unittest.TestCase):
    """The posture is read with SYSTEMD's rules, not with Python's.

    systemd splits an `Environment=` line into one assignment per
    whitespace-separated word OUTSIDE quotes, strips the quotes, and
    ignores a word that is not a `name=value` assignment with a name
    systemd accepts (letters, digits and underscores). A unit whose
    value carries an unquoted space is therefore a unit systemd would
    read differently — and the check must refuse it, not repair it.
    """

    def test_a_quoted_value_stays_whole(self) -> None:
        values = check.unit_environment(
            'Environment="STAR_EDGE_RUST_ROUTES=GET /api/v1/courses"\n'
        )
        self.assertEqual(
            values, {"STAR_EDGE_RUST_ROUTES": "GET /api/v1/courses"}
        )

    def test_a_value_quoted_after_the_name_stays_whole(self) -> None:
        values = check.unit_environment(
            'Environment=STAR_EDGE_RUST_ROUTES="GET /api/v1/courses"\n'
        )
        self.assertEqual(
            values, {"STAR_EDGE_RUST_ROUTES": "GET /api/v1/courses"}
        )

    def test_two_assignments_are_separated_by_whitespace(self) -> None:
        values = check.unit_environment(
            "Environment=STAR_EDGE_MODE=rails-default STAR_PORT=8080\n"
        )
        self.assertEqual(
            values, {"STAR_EDGE_MODE": "rails-default", "STAR_PORT": "8080"}
        )

    def test_the_original_unquoted_unit_is_refused(self) -> None:
        # The defect the owner found: the shipped unit left the route
        # value unquoted, systemd split the assignment at the space, and
        # the service would have received `GET`. Every test passed
        # because they re-parsed the unit in Python.
        original = "\n".join(
            [
                "Environment=STAR_EDGE_MODE=rails-default",
                "Environment=STAR_EDGE_RUST_ROUTES=GET /api/v1/courses",
                "Environment=STAR_CANVAS_ORIGIN=http://canvas.internal:3000",
                "Environment=STAR_EDGE_FRESHNESS_SCOPE=default",
                "Environment=STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS=30",
            ]
        )
        with self.assertRaises(ValueError):
            check.unit_environment(original)
        with self.assertRaises(ValueError):
            check.posture_from_unit(original, UNIT_PATH)

    def test_a_word_that_is_not_an_assignment_is_refused(self) -> None:
        with self.assertRaises(ValueError):
            check.unit_environment("Environment=STAR_PORT=8080 /api/v1/courses\n")

    def test_a_name_systemd_would_ignore_is_refused(self) -> None:
        # systemd only accepts letters, digits and underscores in an
        # environment variable name, and ignores the rest.
        with self.assertRaises(ValueError):
            check.unit_environment("Environment=/api/v1/courses=1\n")

    def test_an_unterminated_quote_is_refused(self) -> None:
        with self.assertRaises(ValueError):
            check.unit_environment('Environment="STAR_EDGE_RUST_ROUTES=GET\n')

    def test_a_backslash_is_refused_rather_than_guessed(self) -> None:
        # systemd reads escapes inside double quotes; this parser refuses
        # to guess what they mean.
        with self.assertRaises(ValueError):
            check.unit_environment('Environment="A=a\\tb"\n')

    def test_the_shipped_unit_is_read_the_way_systemd_reads_it(self) -> None:
        values = check.unit_environment(UNIT_PATH.read_text())
        self.assertEqual(
            values["STAR_EDGE_RUST_ROUTES"], "GET /api/v1/courses"
        )


class TheUnitTheCheckRendersForSystemd(unittest.TestCase):
    """The rendered unit is the shipped unit, with this run's paths.

    The rendering rule is the repo's: every substituted literal must
    appear exactly once in the shipped file, or the check refuses to
    run. The route value is NOT substituted — the proof is that systemd
    hands the running process the value the unit ships.
    """

    def _service(self) -> "check.SystemdService":
        return check.SystemdService(
            "/opt/star-labs/target/release/star-http",
            "postgres://canvas:canvas@localhost:5432/canvas_replay",
            "a-disposable-secret",
            check.posture_from_unit(UNIT_PATH.read_text(), UNIT_PATH),
            "http://127.0.0.1:34567",
            34568,
            REPO_ROOT / "migration" / "tools" / "parity",
            UNIT_PATH.read_text(),
            UNIT_PATH,
        )

    def test_the_rendered_unit_keeps_the_route_value_exactly(self) -> None:
        rendered = self._service().render()
        self.assertIn(
            'Environment="STAR_EDGE_RUST_ROUTES=GET /api/v1/courses"', rendered
        )

    def test_the_rendered_unit_points_at_this_run(self) -> None:
        rendered = self._service().render()
        self.assertIn(
            "ExecStart=/opt/star-labs/target/release/star-http", rendered
        )
        self.assertIn("Environment=STAR_PORT=34568", rendered)
        self.assertIn(
            "Environment=STAR_CANVAS_ORIGIN=http://127.0.0.1:34567", rendered
        )
        self.assertNotIn("/usr/local/bin/star-lms", rendered)
        self.assertNotIn("Environment=STAR_PORT=8080", rendered)


class TheGuardsAreProvisioned(unittest.TestCase):
    """Every variable the unit's guards require is provisioned.

    A guard reads the unit's own environment: the `Environment=`
    assignments plus the protected EnvironmentFile. A guard that names a
    variable NOTHING carries refuses the unit at start, so the deployment
    the check is about cannot come up at all. That is the failure the
    owner saw in CI when the pilot key's guard shipped without the file
    that carries the key's id.
    """

    def test_the_unit_requires_the_pilot_key_id(self) -> None:
        self.assertIn(
            check.PILOT_KEY_VAR, check.guard_variables(UNIT_PATH.read_text())
        )

    def test_the_protected_file_carries_the_pilot_key_id(self) -> None:
        values = check.deployment_environment("dsn", "secret", "1")
        self.assertEqual(values[check.PILOT_KEY_VAR], "1")
        self.assertIn("DATABASE_URL", values)
        self.assertIn("STAR_JWT_SECRET", values)

    def test_no_guard_names_a_variable_nothing_provisions(self) -> None:
        text = UNIT_PATH.read_text()
        values = check.deployment_environment("dsn", "secret", "1")
        self.assertEqual(check.unprovisioned_requirements(text, values), [])

    def test_a_guard_naming_an_unprovisioned_variable_is_reported(self) -> None:
        # The negative control for the rule itself: a guard that names a
        # variable nothing carries has to be REPORTED, or the check would
        # install a unit systemd refuses to start.
        text = UNIT_PATH.read_text() + (
            "\nExecStartPre=/bin/sh -c 'test -n \"$$STAR_EDGE_MISSING\"'\n"
        )
        values = check.deployment_environment("dsn", "secret", "1")
        self.assertEqual(
            check.unprovisioned_requirements(text, values), ["STAR_EDGE_MISSING"]
        )

    def test_the_check_refuses_a_unit_whose_guard_is_not_provisioned(self) -> None:
        text = UNIT_PATH.read_text() + (
            "\nExecStartPre=/bin/sh -c 'test -n \"$$STAR_EDGE_MISSING\"'\n"
        )
        service = check.SystemdService(
            "/opt/star-labs/target/release/star-http",
            "postgres://canvas:canvas@localhost:5432/canvas_replay",
            "a-disposable-secret",
            check.posture_from_unit(UNIT_PATH.read_text(), UNIT_PATH),
            "http://127.0.0.1:34567",
            34568,
            REPO_ROOT / "migration" / "tools" / "parity",
            text,
            UNIT_PATH,
        )
        with self.assertRaises(RuntimeError) as caught:
            service.check_the_guards_can_be_satisfied()
        self.assertIn("STAR_EDGE_MISSING", str(caught.exception))


class TheNegativeControl(unittest.TestCase):
    """The control reproduces the defect the owner found.

    The control starts the SHIPPED unit with the route value UNQUOTED
    and reads what the running process received. It is what proves the
    rule the parser and the proof share is systemd's rule and not
    Python's — a test that cannot fail proves nothing.
    """

    def _service(self) -> "check.SystemdService":
        return check.SystemdService(
            "/opt/star-labs/target/release/star-http",
            "postgres://canvas:canvas@localhost:5432/canvas_replay",
            "a-disposable-secret",
            check.posture_from_unit(UNIT_PATH.read_text(), UNIT_PATH),
            "http://127.0.0.1:34567",
            34568,
            REPO_ROOT / "migration" / "tools" / "parity",
            UNIT_PATH.read_text(),
            UNIT_PATH,
            unquoted=True,
        )

    def test_the_control_renders_the_defective_unit(self) -> None:
        rendered = self._service().render()
        self.assertIn(
            "Environment=STAR_EDGE_RUST_ROUTES=GET /api/v1/courses", rendered
        )
        self.assertNotIn(
            'Environment="STAR_EDGE_RUST_ROUTES=GET /api/v1/courses"', rendered
        )

    def test_the_split_environment_is_reported_as_wrong(self) -> None:
        # What systemd hands the process when the assignment is unquoted:
        # the value `GET`, and nothing else.
        entries = [
            "STAR_EDGE_MODE=rails-default",
            "STAR_EDGE_RUST_ROUTES=GET",
            "STAR_EDGE_FRESHNESS_SCOPE=default",
            "STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS=30",
        ]
        posture = check.posture_from_unit(UNIT_PATH.read_text(), UNIT_PATH)
        problems = check.route_value_problems(entries, posture)
        self.assertTrue(problems)
        self.assertIn("'GET'", problems[0])

    def test_the_whole_pair_is_not_reported_as_wrong(self) -> None:
        entries = [
            "STAR_EDGE_MODE=rails-default",
            "STAR_EDGE_RUST_ROUTES=GET /api/v1/courses",
            "STAR_EDGE_FRESHNESS_SCOPE=default",
            "STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS=30",
        ]
        posture = check.posture_from_unit(UNIT_PATH.read_text(), UNIT_PATH)
        self.assertEqual(check.route_value_problems(entries, posture), [])

    def test_a_second_assignment_carrying_the_path_is_reported(self) -> None:
        entries = [
            "STAR_EDGE_MODE=rails-default",
            "STAR_EDGE_RUST_ROUTES=GET",
            "/api/v1/courses",
            "STAR_EDGE_FRESHNESS_SCOPE=default",
            "STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS=30",
        ]
        posture = check.posture_from_unit(UNIT_PATH.read_text(), UNIT_PATH)
        problems = check.route_value_problems(entries, posture)
        self.assertTrue(any("/api/v1/courses" in problem for problem in problems))


class TheRestoredRows(unittest.TestCase):
    """The rows the check writes are put back the way they were read.

    The check mutates a database — the generation row and the credential it
    seeds — and puts both back when it is done. A restore that writes the
    columns in a different order than the reader read them writes the state
    into the timestamp: the CI run that first proved the deployment failed on
    exactly that ("invalid input syntax for type timestamp with time zone").
    The column lists live in ONE place each, and the reader and the restore
    both build their statements from them, so the two cannot drift apart.
    """

    def test_the_generation_row_has_one_column_list(self) -> None:
        self.assertEqual(
            check.GENERATION_COLUMNS,
            ("scope", "generation", "state", "applied_at", "source_id"),
        )

    def test_the_credential_rows_have_one_column_list(self) -> None:
        self.assertEqual(
            check.ACCESS_TOKEN_COLUMNS,
            (
                "id",
                "user_id",
                "developer_key_id",
                "token",
                "crypted_token",
                "token_hint",
                "purpose",
                "workflow_state",
            ),
        )
        self.assertEqual(
            check.DEVELOPER_KEY_COLUMNS,
            ("id", "name", "workflow_state", "api_key", "scopes"),
        )

    def test_every_list_names_a_column_the_table_has(self) -> None:
        # The tables the check writes are the port's own; the columns are the
        # ones the port reads. A column that does not exist would fail the
        # write, so the lists are asserted against the schema the port ships.
        source = (
            REPO_ROOT / "migration" / "crates" / "star-db" / "migrations"
        ).glob("*.sql")
        schema = "\n".join(path.read_text() for path in source)
        for columns in (
            check.GENERATION_COLUMNS,
            check.ACCESS_TOKEN_COLUMNS,
            check.DEVELOPER_KEY_COLUMNS,
        ):
            for column in columns:
                self.assertIn(column, schema, column)

    def test_the_placeholder_count_matches_the_column_count(self) -> None:
        for columns in (
            check.GENERATION_COLUMNS,
            check.ACCESS_TOKEN_COLUMNS,
            check.DEVELOPER_KEY_COLUMNS,
        ):
            self.assertEqual(
                check._placeholders(columns).count("%s"), len(columns)
            )
            self.assertEqual(
                len(check._column_list(columns).split(", ")), len(columns)
            )


if __name__ == "__main__":
    unittest.main()
