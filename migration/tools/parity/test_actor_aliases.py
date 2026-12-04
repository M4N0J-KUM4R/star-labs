#!/usr/bin/env python3
"""The per-actor corpus: what the tooling guarantees.

The tests cover the two properties the per-actor corpus has to hold:

* a case names the actor it acts as, and the actor decides which
  `access_tokens` row the port resolves the caller from - so the wrong
  identity cannot answer a case that must be refused;
* growing the corpus never destroys what is already there - the import
  refuses a collision, refuses a deletion, and leaves the bytes of the
  cases it did not record alone.

Usage:
    python3 -m unittest discover -s tools/parity -p 'test_actor_aliases.py'
"""

from __future__ import annotations

import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import actor_negative_control  # noqa: E402
import actor_tool  # noqa: E402
import import_recorded  # noqa: E402
import seed_replay_db  # noqa: E402
import token_tool  # noqa: E402

CORPUS = Path(__file__).resolve().parents[2] / "rust" / "app-cases" / "http"


class ActorDefinition(unittest.TestCase):
    """The definition is the vocabulary, and it is honest about its gaps."""

    def test_every_alias_resolves(self):
        for alias in actor_tool.load()["actors"]:
            actor = actor_tool.resolve(alias, require_seedable=False)
            self.assertEqual(actor.alias, alias)

    def test_an_unknown_alias_is_an_error(self):
        with self.assertRaises(KeyError):
            actor_tool.resolve("nobody")

    def test_an_alias_that_cannot_be_used_yet_says_why(self):
        for alias in ("ta", "designer", "account_admin", "site_admin"):
            actor = actor_tool.resolve(alias, require_seedable=False)
            self.assertFalse(actor.seedable, alias)
            self.assertTrue(actor.reason, alias)
            with self.assertRaises(ValueError):
                actor_tool.resolve(alias)

    def test_the_tokens_are_distinct(self):
        base = "a-token"
        tokens = {}
        for alias in actor_tool.load()["actors"]:
            actor = actor_tool.resolve(alias, require_seedable=False)
            if actor.anonymous:
                continue
            token = actor_tool.token_for(alias, base)
            self.assertNotIn(token, tokens, f"{alias} shares a token with {tokens.get(token)}")
            tokens[token] = alias

    def test_the_teacher_keeps_the_base_token(self):
        # The corpus and the replay behaved a certain way before the
        # per-actor corpus existed. The teacher must not change.
        self.assertEqual(actor_tool.token_for("teacher", "base"), "base")


class CaseAlias(unittest.TestCase):
    """A case says who it acts as."""

    def test_an_explicit_alias_wins(self):
        text = '[case]\nactor = "student"\n\n[request]\nmethod = "GET"\npath = "/x"\n'
        self.assertEqual(actor_tool.case_actor(text), "student")

    def test_a_legacy_case_with_a_header_is_the_teacher(self):
        text = '[request]\nmethod = "GET"\npath = "/x"\n\n[request.headers]\nAuthorization = "Bearer __REPLAY_TOKEN__"\n'
        self.assertEqual(actor_tool.case_actor(text), "teacher")

    def test_a_legacy_case_without_a_header_is_anonymous(self):
        text = '[request]\nmethod = "GET"\npath = "/x"\n'
        self.assertEqual(actor_tool.case_actor(text), "anonymous")

    def test_stamping_is_idempotent(self):
        text = '[request]\nmethod = "GET"\npath = "/x"\n'
        once = actor_tool.stamp_actor(text, "student")
        twice = actor_tool.stamp_actor(once, "student")
        self.assertEqual(once, twice)
        self.assertEqual(actor_tool.case_actor(once), "student")

    def test_the_recorded_token_id_comes_from_the_meta(self):
        text = ('[response.headers]\n'
                'x-canvas-meta = "at=10000000000010;dk=10000000000003;o=x;n=y;"\n')
        self.assertEqual(actor_tool.recorded_token_id(text), 10)
        self.assertEqual(actor_tool.recorded_developer_key_id(text), 3)


class Inject(unittest.TestCase):
    """The injector gives every case the token of the actor it names."""

    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        self.teacher = self.dir / "teacher.toml"
        self.teacher.write_text(
            '[request]\nmethod = "GET"\npath = "/x"\n\n'
            '[request.headers]\nAuthorization = "Bearer __REPLAY_TOKEN__"\n', encoding="utf-8")
        self.student = self.dir / "student.toml"
        self.student.write_text(
            '[case]\nactor = "student"\n\n[request]\nmethod = "GET"\npath = "/x"\n\n'
            '[request.headers]\nAuthorization = "Bearer __REPLAY_TOKEN__"\n', encoding="utf-8")
        self.anonymous = self.dir / "anonymous.toml"
        self.anonymous.write_text(
            '[request]\nmethod = "GET"\npath = "/x"\n', encoding="utf-8")

    def test_each_case_gets_its_own_actor_token(self):
        token_tool.inject(self.dir, "base")
        self.assertIn('Authorization = "Bearer base"', self.teacher.read_text())
        self.assertIn(
            'Authorization = "Bearer base:student"', self.student.read_text())

    def test_an_anonymous_case_keeps_no_header(self):
        token_tool.inject(self.dir, "base")
        self.assertNotIn("Authorization", self.anonymous.read_text())

    def test_a_case_that_claims_anonymous_with_a_header_is_refused(self):
        broken = self.dir / "broken.toml"
        broken.write_text(
            '[case]\nactor = "anonymous"\n\n[request]\nmethod = "GET"\npath = "/x"\n\n'
            '[request.headers]\nAuthorization = "Bearer __REPLAY_TOKEN__"\n', encoding="utf-8")
        with self.assertRaises(SystemExit):
            token_tool.inject(self.dir, "base")

    def test_restore_puts_the_placeholder_back(self):
        token_tool.inject(self.dir, "base")
        token_tool.restore(self.dir)
        for path in (self.teacher, self.student):
            self.assertIn("__REPLAY_TOKEN__", path.read_text())


class Seed(unittest.TestCase):
    """The replay seeds one row per actor the corpus names."""

    def setUp(self):
        self.rows = actor_tool.token_rows("base", "secret", ["teacher", "student", "anonymous"])
        self.tokens = {params[0]: params for _, _, params in self.rows
                       if _ == "access_tokens"} if False else {
            params[0]: params for table, _, params in self.rows if table == "access_tokens"}

    def test_one_row_per_actor(self):
        self.assertEqual(sorted(self.tokens), [7, 10])

    def test_the_row_carries_the_actor(self):
        self.assertEqual(self.tokens[7][1], 1)   # user
        self.assertEqual(self.tokens[10][1], 3)  # user

    def test_the_row_is_hashed_the_way_the_port_hashes(self):
        token = self.tokens[10][3]
        self.assertEqual(self.tokens[10][4], actor_tool.hmac_sha1(token, "secret"))

    def test_an_anonymous_actor_has_no_row(self):
        self.assertNotIn("anonymous", {p[2] for p in self.tokens.values()})


class Import(unittest.TestCase):
    """The import grows the corpus without destroying it."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.corpus = self.root / "corpus" / "http"
        self.corpus.mkdir(parents=True)
        self.scratch = self.root / "scratch"
        self.scratch.mkdir()
        self.inputs = self.root / "inputs.jsonl"
        self.secret = "a-live-token"

    def write_case(self, directory: Path, slug: str, actor: str | None = None,
                   token: str = "a-live-token", status: int = 200):
        text = ""
        if actor:
            text += f'[case]\nactor = "{actor}"\n\n'
        text += (
            '[request]\nmethod = "GET"\npath = "/x"\n\n'
            '[request.headers]\nAuthorization = "Bearer '
            f'{token}"\n\n[response]\nstatus = {status}\n'
        )
        (directory / f"{slug}.toml").write_text(text, encoding="utf-8")
        (directory / f"{slug}.body").write_text("[]", encoding="utf-8")

    def write_inputs(self, entries):
        self.inputs.write_text(
            "\n".join(json.dumps(e, sort_keys=True) for e in entries) + "\n",
            encoding="utf-8")

    def test_a_new_case_is_imported_redacted_and_stamped(self):
        self.write_case(self.scratch, "new-case", actor="student")
        self.write_inputs([{
            "name": "new_case", "method": "GET", "path": "/x",
            "headers": {"Authorization": f"Bearer {self.secret}"},
            "actor": "student",
        }])
        code = import_recorded.action_import(_Args(
            scratch=self.scratch, corpus=self.corpus, inputs=self.inputs,
            allow_response_change=False))
        self.assertEqual(code, 0)
        written = (self.corpus / "new-case.toml").read_text()
        self.assertIn('actor = "student"', written)
        self.assertIn("__REPLAY_TOKEN__", written)
        self.assertNotIn(self.secret, written)

    def test_an_existing_case_is_left_alone(self):
        # The corpus holds the redacted form; the recording holds the live
        # token. The import must see them as the same case and leave the
        # committed bytes alone.
        (self.corpus / "old-case.toml").write_text(
            '[case]\nactor = "teacher"\n\n[request]\nmethod = "GET"\npath = "/x"\n\n'
            '[request.headers]\nAuthorization = "Bearer __REPLAY_TOKEN__"\n\n'
            '[response]\nstatus = 200\n', encoding="utf-8")
        (self.corpus / "old-case.body").write_text("[]", encoding="utf-8")
        before = import_recorded.corpus_hashes(self.corpus)
        self.write_case(self.scratch, "old-case", actor="teacher")
        self.write_inputs([{
            "name": "old_case", "method": "GET", "path": "/x",
            "headers": {"Authorization": f"Bearer {self.secret}"},
            "actor": "teacher",
        }])
        code = import_recorded.action_import(_Args(
            scratch=self.scratch, corpus=self.corpus, inputs=self.inputs,
            allow_response_change=False))
        self.assertEqual(code, 0)
        self.assertEqual(before, import_recorded.corpus_hashes(self.corpus))

    def test_a_collision_is_refused(self):
        # The same stable id, a different request: the id means something
        # else now and must not be overwritten.
        (self.corpus / "case.toml").write_text(
            '[request]\nmethod = "GET"\npath = "/other"\n\n[response]\nstatus = 200\n',
            encoding="utf-8")
        self.write_case(self.scratch, "case", actor="teacher")
        self.write_inputs([{
            "name": "case", "method": "GET", "path": "/x",
            "headers": {"Authorization": f"Bearer {self.secret}"},
            "actor": "teacher",
        }])
        code = import_recorded.action_import(_Args(
            scratch=self.scratch, corpus=self.corpus, inputs=self.inputs,
            allow_response_change=False))
        self.assertEqual(code, 1)
        self.assertIn("/other", (self.corpus / "case.toml").read_text())

    def test_a_re_recorded_answer_is_refused_without_the_flag(self):
        self.write_case(self.corpus, "case", actor="teacher", status=200)
        self.write_case(self.scratch, "case", actor="teacher", status=500)
        self.write_inputs([{
            "name": "case", "method": "GET", "path": "/x",
            "headers": {"Authorization": f"Bearer {self.secret}"},
            "actor": "teacher",
        }])
        code = import_recorded.action_import(_Args(
            scratch=self.scratch, corpus=self.corpus, inputs=self.inputs,
            allow_response_change=False))
        self.assertEqual(code, 1)
        self.assertIn("status = 200", (self.corpus / "case.toml").read_text())

    def test_the_import_never_deletes(self):
        self.write_case(self.corpus, "kept-case", actor="teacher")
        self.write_case(self.scratch, "new-case", actor="teacher")
        self.write_inputs([{
            "name": "new_case", "method": "GET", "path": "/x",
            "headers": {"Authorization": f"Bearer {self.secret}"},
            "actor": "teacher",
        }])
        import_recorded.action_import(_Args(
            scratch=self.scratch, corpus=self.corpus, inputs=self.inputs,
            allow_response_change=False))
        self.assertTrue((self.corpus / "kept-case.toml").is_file())

    def test_a_scratch_that_is_the_corpus_is_refused(self):
        self.write_case(self.corpus, "case", actor="teacher")
        self.write_inputs([{
            "name": "case", "method": "GET", "path": "/x",
            "headers": {"Authorization": f"Bearer {self.secret}"},
            "actor": "teacher",
        }])
        code = import_recorded.action_import(_Args(
            scratch=self.corpus, corpus=self.corpus, inputs=self.inputs,
            allow_response_change=False))
        self.assertEqual(code, 2)


class IdentityControl(unittest.TestCase):
    """The control compares the identity that tells the aliases apart.

    The teacher, the revoked credential and the expired credential all act
    for user 1 - what tells them apart is the token row and the credential's
    state. A control that compared the user id would call them the same
    actor and fail on the corpus the lane itself created.
    """

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.cases = self.root / "http"
        self.cases.mkdir()

    def write_case(self, name: str, actor: str, token_id: int | None,
                   key_id: int | None = 1, status: int = 200) -> None:
        text = f'[case]\nactor = "{actor}"\n\n[request]\nmethod = "GET"\npath = "/x"\n'
        if actor != "anonymous":
            text += ('\n[request.headers]\nAuthorization = "Bearer __REPLAY_TOKEN__"\n')
        text += f"\n[response]\nstatus = {status}\n"
        if token_id is not None:
            meta = "at=10000000000007;dk=10000000000001;o=x;n=y;"
            text += f'\n[response.headers]\nx-canvas-meta = "{meta}"\n'
        (self.cases / f"{name}.toml").write_text(text, encoding="utf-8")

    def test_the_credential_states_of_one_user_are_not_a_collision(self):
        # The teacher and the two broken credentials belong to the same
        # user. The control must not call that a collision.
        failures: list[str] = []
        actor_negative_control.check_distinct(failures)
        self.assertEqual(failures, [])
        self.assertEqual(
            actor_tool.resolve("teacher").user_id,
            actor_tool.resolve("teacher:revoked").user_id,
        )
        self.assertNotEqual(
            actor_tool.resolve("teacher").access_token_id,
            actor_tool.resolve("teacher:revoked").access_token_id,
        )
        self.assertNotEqual(
            actor_tool.resolve("teacher").credential,
            actor_tool.resolve("teacher:revoked").credential,
        )

    def test_the_control_passes_for_a_case_that_agrees_with_its_alias(self):
        self.write_case("teacher-case", "teacher", 7)
        self.write_case("revoked-case", "teacher:revoked", None)
        failures: list[str] = []
        actor_negative_control.check_cases(self.cases, failures)
        self.assertEqual(failures, [])

    def test_the_control_fails_when_the_recorded_token_is_not_the_alias(self):
        # The case was recorded with the teacher's token but names the
        # student: the corpus and the recording disagree, and the control
        # has to say so instead of letting it pass for the wrong reason.
        self.write_case("mislabelled", "student", 7)
        failures: list[str] = []
        actor_negative_control.check_cases(self.cases, failures)
        self.assertTrue(failures)
        self.assertIn("the recording used token 7", failures[0])


class _Args:
    """The arguments the import actions read."""

    def __init__(self, scratch, corpus, inputs, allow_response_change=False):
        self.scratch = scratch
        self.corpus = corpus
        self.inputs = inputs
        self.allow_response_change = allow_response_change
        self.base = None
        self.base_path = ""
        self.repo = Path(".")


class Corpus(unittest.TestCase):
    """The committed corpus agrees with itself."""

    def test_every_case_names_a_known_alias(self):
        failures: list[str] = []
        actor_negative_control.check_cases(CORPUS, failures)
        self.assertEqual(failures, [])

    def test_the_actors_are_distinguishable(self):
        failures: list[str] = []
        actor_negative_control.check_distinct(failures)
        self.assertEqual(failures, [])

    def test_the_corpus_names_more_than_one_actor(self):
        aliases = actor_tool.aliases_in_corpus(CORPUS)
        self.assertIn("teacher", aliases)
        self.assertIn("student", aliases)
        self.assertIn("anonymous", aliases)

    def test_no_case_carries_a_live_token(self):
        pattern = "Bearer "
        placeholder = token_tool.PLACEHOLDER
        for path in actor_tool.case_files(CORPUS):
            for line in path.read_text(encoding="utf-8").splitlines():
                if line.strip().startswith("Authorization"):
                    self.assertIn(placeholder, line, path.name)


if __name__ == "__main__":
    unittest.main()
