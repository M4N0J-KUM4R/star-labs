#!/usr/bin/env python3
"""The course copy check's own logic — what a run means, and what it refuses.

The check itself proves the course copy against the binaries the release
ships, a real PostgreSQL and a real byte store. What lives here is the part
that decides what the proof means: the names the copy gives the archive's
files, the comparison of the copied bytes against the archive's bytes, and
the duplicate check the retried copy has to pass.

Nothing here opens a socket, starts a process or touches a database.
"""

from __future__ import annotations

import io
import pathlib
import re
import sys
import unittest
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import course_copy_check as check  # noqa: E402


def archive_of(files: dict[str, bytes]) -> bytes:
    """A zip archive with the given files."""
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as opened:
        for name, data in files.items():
            opened.writestr(name, data)
    return buffer.getvalue()


class TheArchiveReader(unittest.TestCase):
    """The check reads the archive the export delivered."""

    def test_it_reads_the_files_of_the_archive(self) -> None:
        archive = archive_of({"imsmanifest.xml": b"<manifest/>", "a.txt": b"hello"})
        self.assertEqual(
            check.archive_entries(archive),
            {"imsmanifest.xml": b"<manifest/>", "a.txt": b"hello"},
        )

    def test_it_refuses_a_broken_archive(self) -> None:
        with self.assertRaises(check.ProofFailed):
            check.archive_entries(b"not a zip at all")


class TheCopiedNames(unittest.TestCase):
    """The name the copy gives a file of the archive."""

    def test_the_path_separators_become_underscores(self) -> None:
        self.assertEqual(
            check.imported_file_name("wiki_content/12.html"), "wiki_content_12.html"
        )

    def test_a_file_without_a_path_keeps_its_name(self) -> None:
        self.assertEqual(
            check.imported_file_name("imsmanifest.xml"), "imsmanifest.xml"
        )

    def test_the_name_is_the_name_the_worker_writes(self) -> None:
        # The worker stores the name of the file in the archive with the path
        # separators replaced; the check has to look for the same name.
        source = (
            HERE.parent.parent
            / "crates"
            / "star-worker"
            / "src"
            / "course_copy.rs"
        ).read_text()
        self.assertIn('name.replace(\'/\', "_")', source)


class TheBytesProof(unittest.TestCase):
    """The copied files must hold the archive's bytes."""

    def setUp(self) -> None:
        self.expected = {
            "imsmanifest.xml": b"<manifest/>",
            "wiki_content/12.html": b"<p>the body</p>",
        }
        self.copied = [
            check.CopiedFile(
                id=1,
                display_name="imsmanifest.xml",
                md5=check.digest(b"<manifest/>"),
                storage_key="0000/0001/imsmanifest.xml",
            ),
            check.CopiedFile(
                id=2,
                display_name="wiki_content/12.html",
                md5=check.digest(b"<p>the body</p>"),
                storage_key="0000/0002/wiki_content_12.html",
            ),
        ]

    def test_a_faithful_copy_has_no_problem(self) -> None:
        self.assertEqual(check.bytes_problems(self.expected, self.copied), [])

    def test_a_missing_file_is_a_problem(self) -> None:
        self.assertTrue(
            check.bytes_problems(
                dict(self.expected, **{"course_content.json": b"{}"}), self.copied
            )
        )

    def test_a_second_copy_of_the_same_file_is_a_problem(self) -> None:
        twice = self.copied + [self.copied[0]]
        problems = check.bytes_problems(self.expected, twice)
        self.assertTrue(any("2 times" in problem for problem in problems), problems)

    def test_a_wrong_digest_is_a_problem(self) -> None:
        wrong = [
            check.CopiedFile(
                id=1,
                display_name="imsmanifest.xml",
                md5=check.digest(b"something else"),
                storage_key="0000/0001/imsmanifest.xml",
            ),
            self.copied[1],
        ]
        problems = check.bytes_problems(self.expected, wrong)
        self.assertTrue(any("digest" in problem for problem in problems), problems)

    def test_a_copy_without_bytes_is_a_problem(self) -> None:
        without = [
            check.CopiedFile(
                id=1,
                display_name="imsmanifest.xml",
                md5=check.digest(b"<manifest/>"),
                storage_key=None,
            ),
            self.copied[1],
        ]
        problems = check.bytes_problems(self.expected, without)
        self.assertTrue(any("no bytes" in problem for problem in problems), problems)


class TheDuplicateProof(unittest.TestCase):
    """The retried copy must hold every effect once."""

    def test_a_row_that_appears_once_is_no_problem(self) -> None:
        rows = [(1, "a page"), (2, "another page")]
        self.assertEqual(check.duplicate_problems(rows, 1, "the page title"), [])

    def test_a_duplicated_row_is_a_problem(self) -> None:
        rows = [(1, "a page"), (2, "a page")]
        problems = check.duplicate_problems(rows, 1, "the page title")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("2 times", problems[0])


class TheCheckItself(unittest.TestCase):
    """The check is a proof, not a report."""

    def test_it_names_the_settings_it_needs(self) -> None:
        text = (HERE / "course_copy_check.py").read_text()
        for name in (
            "DATABASE_URL",
            "STAR_JWT_SECRET",
            "STAR_STORAGE_DIR",
            "HTTP_BIN",
            "WORKER_BIN",
            "MINT_BIN",
            "STAR_PORT",
        ):
            self.assertIn(name, text, name)

    def test_it_holds_no_credential(self) -> None:
        # A secret never belongs in a committed file: the check reads the
        # settings it needs out of the environment.
        text = (HERE / "course_copy_check.py").read_text()
        literal = re.compile(
            r"(?i)(password|secret|token|api_key)\s*=\s*[\"'][^\"']{8,}[\"']"
        )
        self.assertIsNone(literal.search(text), literal.search(text))
        self.assertNotIn("Bearer ey", text)

    def test_it_kills_the_worker_with_a_real_signal(self) -> None:
        text = (HERE / "course_copy_check.py").read_text()
        self.assertIn("signal.SIGKILL", text)
        self.assertIn("os.kill(", text)
        # The kill has to be checked: a worker that died another way is not the
        # proof.
        self.assertIn("worker.returncode != -signal.SIGKILL", text)

    def test_the_data_is_disposable(self) -> None:
        text = (HERE / "course_copy_check.py").read_text()
        self.assertIn("@test.local", text)
        self.assertIn("not-a-real-hash", text)


if __name__ == "__main__":
    unittest.main()
