import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from read_packet import packet


class ReadPacketTest(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = Path(d.name)
        old = os.getcwd()
        os.chdir(self.root)
        self.addCleanup(os.chdir, old)
        subprocess.run(["git", "init", "-q"], check=True)
        Path("one").write_text("äbcde", encoding="utf-8")
        Path("two").write_text("other")
        Path("bad").write_bytes(b"abc\x00z")
        Path("link").symlink_to("two")
        subprocess.run(["git", "add", "."], check=True)
        subprocess.run(["git", "-c", "user.name=test", "-c", "user.email=test@example.invalid",
                        "commit", "-qm", "fixture"], check=True)
        Path("one").write_text("uncommitted")
        Path("local").write_text("not in git")

    def test_commit_order_and_total_budget(self):
        r = packet("HEAD", ["two", "one", "two"], 7, 10, 4)
        self.assertEqual([(f["path"], f["text"], f["truncated"]) for f in r["files"]],
                         [("two","other",False), ("one","ä",True)])

    def test_utf8_split(self):
        self.assertEqual(packet("HEAD", ["one"], 1, 1, 1)["files"][0]["text"], "")

    def test_reject_untracked_binary_symlink_and_parent(self):
        for p in ["local", "bad", "link", "../one"]:
            with self.subTest(p=p), self.assertRaises(ValueError):
                packet("HEAD", [p], 32, 32, 2)
