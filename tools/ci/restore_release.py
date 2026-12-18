"""Reuse only an exact-SHA GNU release from the successful main push workflow."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

FILES = {"star-http", "star-worker", "BUILD_INFO"}


def select_run(runs, sha):
    return next((r["databaseId"] for r in runs
                 if r.get("headSha") == sha and r.get("headBranch") == "main"
                 and r.get("event") == "push" and r.get("status") == "completed"
                 and r.get("conclusion") == "success"
                 and isinstance(r.get("databaseId"), int)), None)


def validate(directory, sha):
    meta = (directory / "BUILD_INFO").read_text(encoding="utf-8").splitlines()
    for key, value in {"commit": sha, "branch": "main",
                       "target": "x86_64-unknown-linux-gnu",
                       "binaries": "star-http,star-worker"}.items():
        values = [line.partition("=")[2] for line in meta if line.startswith(key + "=")]
        if values != [value]:
            raise ValueError(f"invalid BUILD_INFO field: {key}")
    expected = {}
    for line in (directory / "SHA256SUMS").read_text(encoding="utf-8").splitlines():
        match = re.fullmatch(r"([a-f0-9]{64})  ([a-zA-Z_-]+)", line)
        if not match or match[2] not in FILES or match[2] in expected:
            raise ValueError("invalid SHA256SUMS entry")
        expected[match[2]] = match[1]
    if expected.keys() != FILES:
        raise ValueError("incomplete SHA256SUMS")
    for name, digest in expected.items():
        path = directory / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"invalid artifact file: {name}")
        with path.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
                raise ValueError(f"checksum mismatch: {name}")
    for name in ("star-http", "star-worker"):
        with (directory / name).open("rb") as stream:
            header = stream.read(20)
        if header[:6] != b"\x7fELF\x02\x01" or header[18:20] != b"\x3e\x00":
            raise ValueError(f"not a native Linux x86-64 executable: {name}")


def gh(*arguments):
    return subprocess.check_output(["gh", *arguments], stderr=subprocess.PIPE, timeout=90)


def restore(repo, sha, output):
    if not re.fullmatch(r"[0-9a-f]{40}", sha):
        raise ValueError("expected full commit SHA")
    try:
        data = gh("run", "list", "-R", repo, "--workflow", "production-build.yml",
                  "--branch", "main", "--commit", sha, "--event", "push",
                  "--status", "success", "--limit", "5", "--json",
                  "databaseId,headSha,headBranch,event,status,conclusion")
        run = select_run(json.loads(data), sha)
    except (subprocess.SubprocessError, json.JSONDecodeError):
        print("Release lookup unavailable; build the current commit normally.")
        return False
    if run is None:
        print("No trusted release run at this SHA; build the current commit normally.")
        return False
    with tempfile.TemporaryDirectory(prefix="verified-release-") as temp:
        try:
            gh("run", "download", "-R", repo, str(run),
               "-n", "star-lms-release-" + sha, "-D", temp)
        except subprocess.SubprocessError:
            print("Exact release artifact unavailable; build the current commit normally.")
            return False
        source = Path(temp)
        # An artifact which downloads successfully but fails verification is
        # an error, not a cache miss. Never install its contents.
        validate(source, sha)
        output.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=output.parent, delete=False) as dst:
            try:
                with (source / "star-http").open("rb") as src:
                    shutil.copyfileobj(src, dst)
                dst.close()
                os.chmod(dst.name, 0o755)
                os.replace(dst.name, output)
            finally:
                Path(dst.name).unlink(missing_ok=True)
    print(f"Verified release artifact: {repo} run {run}, SHA {sha}")
    return True


if __name__ == "__main__":
    restored = restore(os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_SHA"],
                       Path("migration/target/release/star-http"))
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as handle:
        print(f"restored={str(restored).lower()}", file=handle)
