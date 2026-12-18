#!/usr/bin/env python3
"""Read selected UTF-8 blobs from one git commit concurrently. No network or dependencies."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess


def git(*args):
    return subprocess.check_output(["git", *args])


def positive(n):
    n = int(n)
    if n < 1:
        raise argparse.ArgumentTypeError("expected a positive integer")
    return n


def packet(ref, paths, budget, limit, workers):
    root = git("rev-parse", "--show-toplevel").decode().strip()
    sha = git("-C", root, "rev-parse", "--verify", "--end-of-options", ref + "^{commit}").decode().strip()
    # Literal paths only. Ignore untracked files, worktree edits, symlinks, and submodules.
    paths = list(dict.fromkeys(paths))
    if not 1 <= len(paths) <= 128:
        raise ValueError("supply 1..128 distinct repo-relative file paths")
    for p in paths:
        if Path(p).is_absolute() or ".." in Path(p).parts or not p or "\x00" in p:
            raise ValueError("expected a repo-relative file path")
    rows = git("-C", root, "--literal-pathspecs", "ls-tree", "-l", "-z", sha, "--", *paths)
    blobs = {}
    for row in rows.split(b"\0"):
        if row:
            meta, path = row.split(b"\t", 1)
            mode, kind, oid, size = meta.split()
            if mode in (b"100644", b"100755") and kind == b"blob":
                blobs[path.decode()] = (oid.decode(), int(size))
    requests = []
    for p in paths:
        if p not in blobs:
            raise ValueError(f"not a regular committed file at {sha[:8]}: {p}")
        oid, size = blobs[p]
        n = min(size, limit, budget)
        requests.append((p, oid, size, n))
        budget -= n

    def read(req):
        p, oid, size, n = req
        data = b""
        if n:
            with subprocess.Popen(["git", "-C", root, "cat-file", "blob", oid], stdout=subprocess.PIPE) as proc:
                data = proc.stdout.read(n)
                proc.stdout.close()
                rc = proc.wait()
                if len(data) != n or (n == size and rc != 0):
                    raise OSError(f"short read: {p}")
            if b"\0" in data:
                raise ValueError(f"not text: {p}")
        # A byte cap may split the last code point; do not invent a replacement character.
        import codecs
        content = codecs.getincrementaldecoder("utf-8")().decode(data, final=n == size)
        return dict(path=p, git_blob=oid, size=size, bytes_read=n, truncated=n<size, text=content)
    with ThreadPoolExecutor(max_workers=min(workers, 8, len(paths))) as pool:
        files = list(pool.map(read, requests))
    return dict(commit=sha, files=files)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--ref", default="HEAD")
    ap.add_argument("--workers", default=4, type=positive)
    ap.add_argument("--max-bytes", default=131072, type=positive)
    ap.add_argument("--file-bytes", default=32768, type=positive)
    ap.add_argument("paths", nargs="+")
    a = ap.parse_args()
    try:
        print(json.dumps(packet(a.ref, a.paths, a.max_bytes, a.file_bytes, a.workers), ensure_ascii=False))
    except (OSError, ValueError, subprocess.CalledProcessError) as e:
        ap.exit(2, f"{e}\n")
