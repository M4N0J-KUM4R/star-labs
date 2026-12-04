import hashlib
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from restore_release import select_run, validate

SHA = "1" * 40


class ReleaseRestoreTests(unittest.TestCase):
    def test_only_successful_exact_main_push_can_supply_artifact(self):
        trusted = dict(databaseId=1, headSha=SHA, headBranch="main", event="push",
                       status="completed", conclusion="success")
        for k, value in dict(headSha="2" * 40, headBranch="pull", event="pull_request",
                             status="in_progress", conclusion="failure").items():
            with self.subTest(k=k):
                self.assertIsNone(select_run([{**trusted, k: value}], SHA))
        self.assertEqual(select_run([trusted], SHA), 1)

    def test_bundle_checksums_and_provenance_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            elf = b"\x7fELF\x02\x01" + b"\0" * 12 + b"\x3e\x00"
            files = dict.fromkeys(("star-http", "star-worker"), elf)
            files["BUILD_INFO"] = (
                f"branch=main\ncommit={SHA}\ntarget=x86_64-unknown-linux-gnu\n"
                "binaries=star-http,star-worker\n"
            ).encode()
            for k, v in files.items():
                (directory / k).write_bytes(v)
            manifest = "".join(f"{hashlib.sha256(v).hexdigest()}  {k}\n"
                               for k, v in files.items())
            (directory / "SHA256SUMS").write_text(manifest)
            validate(directory, SHA)
            with self.assertRaisesRegex(ValueError, "commit"):
                validate(directory, "2" * 40)
            (directory / "star-worker").write_bytes(b"wrong")
            with self.assertRaisesRegex(ValueError, "checksum"):
                validate(directory, SHA)
            (directory / "SHA256SUMS").write_text(manifest + manifest)
            with self.assertRaisesRegex(ValueError, "entry"):
                validate(directory, SHA)
