#!/usr/bin/env python3
"""Attachment-byte reconciliation -- the "Files" row of the MIG-16 gate.

The handoff's file row asks for source/target attachment ids and context to
match and then for size and a digest over the *actual bytes* to agree. An
object-store ETag is not a portable byte digest, so this computes SHA-256
over the bytes it reads and compares the two sides on that.

Each side is a directory:

    <side>/manifest.json  {"schema": "attachments/v1",
                           "attachments": [{"id": ..., "tenant": ...,
                                            "context": ..., "path": ...}]}
    <side>/<path>         the attachment bytes

The manifest is the index of what a side claims to hold; the bytes on disk are
the evidence. A manifest path may not leave its root: it may not be absolute,
may not contain a `..` component, and may not resolve (through symlinks)
outside the root.

Only the two supplied roots are read. No file content is ever printed and no
credential is read or needed -- a finding carries sizes and digests only.

Stdlib-only Python 3: no network, no database, no shared state.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
from pathlib import Path, PurePosixPath
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))

from reconcile import Finding  # noqa: E402

SCHEMA = "attachments/v1"
MANIFEST_NAME = "manifest.json"
CHUNK = 65536

# The tenant an attachment belongs to is also its storage boundary: its
# bytes live under that tenant's own directory.
TENANT_PREFIX = "tenant-"


def sha256_and_size(path: Path) -> tuple[int, str]:
    """Size and SHA-256 over the bytes actually read from the file.

    The size is counted from the bytes read, not from the directory entry, so
    a truncated file is a short file rather than a short file with a long
    name.
    """
    digest = hashlib.sha256()
    size = 0
    with path.open("rb") as handle:
        while True:
            block = handle.read(CHUNK)
            if not block:
                break
            size += len(block)
            digest.update(block)
    return size, digest.hexdigest()


def resolve_inside(root: Path, relative: Any) -> tuple[Path | None, str | None]:
    """Resolve a manifest path inside `root`, or refuse it.

    Returns `(path, None)` when the path may be read, and `(None, code)`
    when it must be refused before any byte is read:

      * `PATH_ESCAPE` -- the path leaves the root;
      * `SYMLINK_REJECTED` -- the path, or any component of it, is a
        symlink. A link inside the root can point at another tenant's
        bytes, and a static synthetic fixture has no reason to use one, so
        a link is refused outright rather than followed.

    Only the components *below* the root are checked: the root itself is
    supplied by the caller and may legitimately sit behind a symlink.
    """
    if not isinstance(relative, str):
        return None, "PATH_ESCAPE"
    text = relative.strip()
    if not text or text.startswith("~"):
        return None, "PATH_ESCAPE"
    if os.path.isabs(text) or os.path.splitdrive(text)[0]:
        return None, "PATH_ESCAPE"
    parts = PurePosixPath(text).parts
    if not parts or any(part in ("..", "") for part in parts):
        return None, "PATH_ESCAPE"
    prefix = Path(root)
    for part in parts:
        prefix = prefix / part
        if os.path.islink(prefix):
            return None, "SYMLINK_REJECTED"
    root_real = os.path.realpath(root)
    target = os.path.realpath(root / PurePosixPath(text))
    if target != root_real and not target.startswith(root_real + os.sep):
        return None, "PATH_ESCAPE"
    return root / PurePosixPath(text), None


def load_side(root: Path) -> dict[str, Any]:
    """Read one side's manifest. A broken manifest is an error, not a finding."""
    manifest_path = Path(root) / MANIFEST_NAME
    if manifest_path.is_symlink():
        raise ValueError(f"{manifest_path}: the manifest must not be a symlink")
    data = json.loads(manifest_path.read_text())
    if data.get("schema") != SCHEMA:
        raise ValueError(f"{manifest_path}: expected schema {SCHEMA!r}, "
                         f"got {data.get('schema')!r}")
    entries = data.get("attachments")
    if not isinstance(entries, list):
        raise ValueError(f"{manifest_path}: missing an 'attachments' list")
    return {"root": Path(root), "entries": entries}


def _read_side(side: dict[str, Any], label: str,
               findings: list[Finding]) -> dict[Any, dict[str, Any]]:
    """Every entry of one side, by attachment id.

    The declared tenant and context are kept even when the bytes are
    refused -- the refusal is the finding, and the declaration is what the
    other side is compared against. `size` and `digest` stay None when the
    bytes were not read, so no comparison is made on bytes nobody looked at.
    """
    read: dict[Any, dict[str, Any]] = {}
    seen: set[Any] = set()
    for entry in side["entries"]:
        attachment_id = entry.get("id")
        tenant = entry.get("tenant")
        if attachment_id in seen:
            findings.append(Finding(
                "ATTACHMENT_DUPLICATE",
                f"attachment id {attachment_id} appears twice in the {label} manifest",
                tenant=tenant, table="attachments", source_id=attachment_id))
            continue
        seen.add(attachment_id)
        if not isinstance(tenant, str) or not tenant.strip():
            findings.append(Finding(
                "TENANT_MISSING",
                "the attachment declares no tenant",
                table="attachments", source_id=attachment_id))
            continue
        relative = entry.get("path")
        record: dict[str, Any] = {"tenant": tenant, "context": entry.get("context"),
                                  "size": None, "digest": None}
        read[attachment_id] = record
        resolved, refusal = resolve_inside(side["root"], relative)
        if refusal is not None:
            findings.append(Finding(
                refusal,
                f"manifest path {relative!r} is refused on the {label} side",
                tenant=tenant, table="attachments", source_id=attachment_id))
            continue
        # the tenant is also the storage boundary: the bytes must live under
        # the attachment's own tenant directory. A path that names another
        # tenant is not read at all.
        first = PurePosixPath(str(relative)).parts[0]
        if first != tenant:
            findings.append(Finding(
                "FILE_TENANT_PATH_MISMATCH",
                f"bytes live under {first!r} but the attachment declares tenant {tenant!r}",
                tenant=tenant, table="attachments", source_id=attachment_id))
            continue
        if not resolved.is_file():
            findings.append(Finding(
                "FILE_MISSING",
                f"{relative} does not exist on the {label} side",
                tenant=tenant, table="attachments", source_id=attachment_id))
            continue
        size, digest = sha256_and_size(resolved)
        record["size"] = size
        record["digest"] = digest
    return read


def reconcile_attachments(source_root: Path, target_root: Path) -> dict[str, Any]:
    """Compare two attachment sides on id, tenant, context, size and digest."""
    findings: list[Finding] = []
    source = load_side(Path(source_root))
    target = load_side(Path(target_root))
    source_files = _read_side(source, "source", findings)
    target_files = _read_side(target, "target", findings)

    for attachment_id, left in source_files.items():
        right = target_files.get(attachment_id)
        if right is None:
            findings.append(Finding(
                "ATTACHMENT_MISSING",
                "the source attachment has no imported counterpart",
                tenant=left["tenant"], table="attachments", source_id=attachment_id))
            continue
        if left["tenant"] != right["tenant"]:
            findings.append(Finding(
                "ATTACHMENT_TENANT_MISMATCH",
                f"source tenant {left['tenant']} but imported tenant {right['tenant']}",
                tenant=left["tenant"], table="attachments", source_id=attachment_id))
        if left["context"] != right["context"]:
            findings.append(Finding(
                "ATTACHMENT_CONTEXT_MISMATCH",
                f"source context {left['context']} but imported context {right['context']}",
                tenant=left["tenant"], table="attachments", source_id=attachment_id))
        # a side whose bytes were refused is not compared on size or digest:
        # the refusal is already a finding, and there are no bytes to compare
        if left["size"] is None or right["size"] is None:
            continue
        if left["size"] != right["size"]:
            findings.append(Finding(
                "FILE_SIZE_MISMATCH",
                f"source {left['size']} bytes, imported {right['size']} bytes",
                tenant=left["tenant"], table="attachments", source_id=attachment_id))
        if left["digest"] != right["digest"]:
            findings.append(Finding(
                "FILE_DIGEST_MISMATCH",
                f"source sha256 {left['digest']}, imported sha256 {right['digest']}",
                tenant=left["tenant"], table="attachments", source_id=attachment_id))

    for attachment_id, right in target_files.items():
        if attachment_id not in source_files:
            findings.append(Finding(
                "ATTACHMENT_UNEXPECTED",
                "the imported attachment has no source counterpart",
                tenant=right["tenant"], table="attachments", source_id=attachment_id))

    counts: dict[str, dict[str, int]] = {}
    for label, files in (("source", source_files), ("target", target_files)):
        for info in files.values():
            if info["size"] is None:
                continue
            bucket = counts.setdefault(info["tenant"] or "(global)",
                                      {"source": 0, "target": 0})
            bucket[label] += 1

    return {
        "ok": not findings,
        "counts": {"attachments": counts},
        "findings": [f.as_dict() for f in findings],
    }


def render(report: dict[str, Any]) -> str:
    lines = ["attachment bytes (source vs imported):"]
    for tenant, bucket in sorted(report["counts"]["attachments"].items()):
        lines.append(f"  attachments  {tenant:<12} source={bucket['source']:<4} "
                     f"target={bucket['target']:<4}")
    if report["findings"]:
        lines.append(f"findings: {len(report['findings'])}")
        for finding in report["findings"]:
            where = " ".join(f"{k}={v}" for k, v in finding.items()
                             if k not in ("code", "detail"))
            lines.append(f"  [{finding['code']}] {where}: {finding['detail']}")
    else:
        lines.append("findings: 0 -- every attachment id, tenant, context, size "
                     "and sha256 agree")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--source", required=True, type=Path,
                        help="source attachment side directory")
    parser.add_argument("--target", required=True, type=Path,
                        help="imported attachment side directory")
    parser.add_argument("--json", action="store_true",
                        help="print the report as JSON")
    args = parser.parse_args(argv)

    report = reconcile_attachments(args.source, args.target)
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        print(render(report))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
