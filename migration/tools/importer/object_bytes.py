#!/usr/bin/env python3
"""The file bytes: the imported object side, and who may download them.

The reconciliation gate's "Files" row asks for two things: the source and the
imported attachment must match on id, tenant and context, and the bytes must
match on size and a digest taken over the bytes themselves. An object-store
ETag is not a portable byte digest -- it is a hash of whatever the store
happens to hash -- so the comparison here is the reconciler's own
`sha256_and_size` over the bytes it reads, and the side-by-side comparison
is the reconciler's own `reconcile_attachments`.

Nothing in this module invents a second byte-digest notion: the digest, the
path safety and the finding vocabulary all come from
`tools/reconcile/attachments.py`, which is imported, not copied.

Two identities are kept apart on purpose:

  * the OBJECT KEY -- the external identity of the stored object
    ("att-a-1"). It is preserved verbatim, it is what the manifest names,
    and it is what the database row carries in `attachments.uuid`.
  * the ATTACHMENT ID -- the Rails-shaped id of the attachment row
    (8101). It is mapped the way every other tenant-scoped id is mapped:
    the tenant's base plus the source id.

The object side therefore keeps the key the source used, and the database
keeps the mapped id; the crosswalk between them is `attachments.uuid`, and
the check in `crosswalk` is what fails when the two ever drift apart.

The download decision is stated here rather than taken from the port: the
port's own authorization path lives in `migration/crates/star-files`
(`attachment_download_allowed`), and it is the port's Rust tests that prove
it. What this module proves is that the imported rows answer the policy the
port's permission registry states -- a caller may download a file attached
to a submission when they hold `manage_grades` on that submission's course,
which the registry grants to a teacher or a TA -- and that a denied caller
is refused without the bytes leaking.

What this module does not prove: nothing here runs the port, and the bytes
it compares are synthetic fixture bytes. It is not a conversion of a real
object inventory.
"""

from __future__ import annotations

import json
import pathlib
import shutil
import sys
from typing import Any

TOOL_DIR = pathlib.Path(__file__).resolve().parent
RECONCILE_DIR = TOOL_DIR.parent / "reconcile"

if str(RECONCILE_DIR) not in sys.path:
    sys.path.insert(0, str(RECONCILE_DIR))

import attachments  # noqa: E402  -- the reconciler's byte digest and findings

# The schema the object manifests use. It is the reconciler's schema: the
# imported side has to be readable by the reconciler's own comparison.
MANIFEST_SCHEMA = attachments.SCHEMA

# The context key the source names an attachment by: the context type and
# the context id, lowercased, joined by a colon ("submission:7001").
def context_key(context_type: str, context_id: Any) -> str:
    """The context key an object is filed under."""
    return f"{context_type.lower()}:{context_id}"


# ---------------------------------------------------------------------------
# the inventory on the source side
# ---------------------------------------------------------------------------

class Inventory:
    """The objects the source side holds, by object key.

    The manifest is the index of what the side claims to hold; the bytes on
    disk are the evidence. A path that leaves the root, or that is a
    symlink, is refused by the reconciler's own resolver before any byte is
    read.
    """

    def __init__(self, root: pathlib.Path):
        """The inventory the source side holds, read from its manifest."""
        self.root = pathlib.Path(root)
        side = attachments.load_side(self.root)
        self.entries: dict[str, dict[str, Any]] = {}
        for entry in side["entries"]:
            key = entry.get("id")
            if key is None:
                continue
            resolved, refusal = attachments.resolve_inside(self.root,
                                                           entry.get("path"))
            self.entries[key] = {
                "id": key,
                "tenant": entry.get("tenant"),
                "context": entry.get("context"),
                "path": entry.get("path"),
                "resolved": resolved,
                "refusal": refusal,
            }

    def get(self, key: str) -> dict[str, Any] | None:
        """One object of the inventory, or None when it holds no such key."""
        return self.entries.get(key)


# ---------------------------------------------------------------------------
# planning: which attachments may be imported at all
# ---------------------------------------------------------------------------

def plan(attachment_rows: list[dict[str, Any]],
         inventory: Inventory) -> tuple[list[dict[str, Any]],
                                        list[dict[str, Any]]]:
    """The attachment rows whose object exists, and the ones quarantined.

    A row is quarantined -- never dropped, never written with a guessed
    size -- when its object key is not in the inventory, when the inventory
    files it under another tenant, when the inventory names another context,
    or when its bytes cannot be read at all.
    """
    kept: list[dict[str, Any]] = []
    quarantined: list[dict[str, Any]] = []
    for row in attachment_rows:
        key = row.get("uuid")
        entry = inventory.get(key) if key is not None else None
        if entry is None:
            quarantined.append({
                "family": "attachments",
                "table": "attachments",
                "source_id": row.get("source_id"),
                "reason": f"the object key {key!r} is not in the object "
                          f"inventory",
            })
            continue
        if entry["tenant"] != row.get("tenant"):
            quarantined.append({
                "family": "attachments",
                "table": "attachments",
                "source_id": row.get("source_id"),
                "reason": f"the object is filed under tenant "
                          f"{entry['tenant']!r}, but the attachment belongs to "
                          f"{row.get('tenant')!r}",
            })
            continue
        expected = context_key(row.get("context_type", "Submission"),
                               row.get("source_context_id"))
        if entry["context"] != expected:
            quarantined.append({
                "family": "attachments",
                "table": "attachments",
                "source_id": row.get("source_id"),
                "reason": f"the object is filed under context "
                          f"{entry['context']!r}, but the attachment belongs "
                          f"to {expected!r}",
            })
            continue
        if entry["refusal"] is not None:
            quarantined.append({
                "family": "attachments",
                "table": "attachments",
                "source_id": row.get("source_id"),
                "reason": f"the object path {entry['path']!r} was refused "
                          f"({entry['refusal']})",
            })
            continue
        resolved = entry["resolved"]
        if resolved is None or not resolved.is_file():
            quarantined.append({
                "family": "attachments",
                "table": "attachments",
                "source_id": row.get("source_id"),
                "reason": f"the object {key!r} has no readable bytes",
            })
            continue
        size, digest = attachments.sha256_and_size(resolved)
        planned = dict(row)
        planned["size"] = size
        planned["sha256"] = digest
        planned["source_path"] = str(resolved)
        planned["object_key"] = key
        planned["object_context"] = entry["context"]
        planned["object_tenant"] = entry["tenant"]
        kept.append(planned)
    return kept, quarantined


# ---------------------------------------------------------------------------
# writing the imported side
# ---------------------------------------------------------------------------

def import_bytes(source_root: pathlib.Path, imported_root: pathlib.Path,
                 records: list[dict[str, Any]]) -> dict[str, Any]:
    """Write the bytes of every imported attachment, and the manifest.

    The bytes are copied from the source side and the manifest is written
    in the reconciler's own schema, with the object key and the source's
    context key: the imported side names the same objects the source named
    them by, which is what lets the reconciler's comparison line the two
    sides up.

    Writing the same records twice writes the same bytes over the same
    names: the second application of an import does not add an object.
    """
    imported_root = pathlib.Path(imported_root)
    imported_root.mkdir(parents=True, exist_ok=True)
    entries = []
    digests: dict[str, str] = {}
    for record in records:
        tenant = record["object_tenant"]
        relative = f"{tenant}/{record['filename']}"
        target = imported_root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(record["source_path"], target)
        # The size and the digest are taken from the bytes that were
        # written, not from the source: that is the whole point.
        size, digest = attachments.sha256_and_size(target)
        digests[record["object_key"]] = digest
        entries.append({
            "id": record["object_key"],
            "tenant": tenant,
            "context": record["object_context"],
            "path": relative,
        })
    manifest = {
        "schema": MANIFEST_SCHEMA,
        "side": "target",
        "attachments": entries,
    }
    (imported_root / "manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n")
    return {"manifest": manifest, "digests": digests}


def compare(source_root: pathlib.Path,
            imported_root: pathlib.Path) -> dict[str, Any]:
    """Compare the two sides with the reconciler's own comparison.

    The result is the reconciler's report: ids, tenants, contexts, sizes
    and SHA-256 over the bytes. A byte that changed without changing its
    length is caught by the digest, not by the size.
    """
    return attachments.reconcile_attachments(pathlib.Path(source_root),
                                              pathlib.Path(imported_root))


# ---------------------------------------------------------------------------
# the crosswalk between the database rows and the object side
# ---------------------------------------------------------------------------

def crosswalk(attachment_rows: list[dict[str, Any]],
              persisted: list[dict[str, Any]],
              inventory: Inventory) -> list[str]:
    """The problems with the join between the rows and the objects.

    `persisted` is what the database returned: one dict per attachment row
    with its id, uuid, context id, size and user id. The check is that
    every object key in the inventory that belongs to an imported attachment
    is the uuid of exactly one persisted row, that the row's context id is
    the mapped context id, and that the size in the row is the size of the
    bytes that were written.
    """
    problems: list[str] = []
    by_uuid: dict[str, dict[str, Any]] = {}
    for row in persisted:
        uuid = row.get("uuid")
        if uuid in by_uuid:
            problems.append(f"the object key {uuid!r} is carried by two "
                            f"attachment rows")
            continue
        by_uuid[uuid] = row
    for record in attachment_rows:
        uuid = record["object_key"]
        row = by_uuid.get(uuid)
        if row is None:
            problems.append(f"the object key {uuid!r} has no attachment row")
            continue
        if row.get("context_id") != record.get("context_id"):
            problems.append(
                f"the object key {uuid!r} has context id "
                f"{row.get('context_id')}, not the mapped {record.get('context_id')}")
        if row.get("size") != record.get("size"):
            problems.append(
                f"the object key {uuid!r} has size {row.get('size')}, not "
                f"the {record.get('size')} bytes that were written")
        if row.get("user_id") != record.get("user_id"):
            problems.append(
                f"the object key {uuid!r} has user id {row.get('user_id')}, "
                f"not {record.get('user_id')}")
    for uuid in by_uuid:
        if uuid not in {record["object_key"] for record in attachment_rows}:
            problems.append(f"the object key {uuid!r} has no imported object")
    return problems


# ---------------------------------------------------------------------------
# the download decision
# ---------------------------------------------------------------------------

# The role kinds the port's permission registry grants `manage_grades` to
# (`migration/crates/star-permissions/src/registry.rs`: true_for is
# TeacherEnrollment, TaEnrollment and AccountAdmin). A caller who holds one
# of them in the submission's course may download the file.
GRADER_ROLE_TYPES = ("TeacherEnrollment", "TaEnrollment")
GRADER_ROLES = ("teacher", "ta")


def download_decision(attachment: dict[str, Any],
                      caller_id: Any,
                      submissions: dict[Any, dict[str, Any]],
                      assignments: dict[Any, dict[str, Any]],
                      enrollments: list[dict[str, Any]],
                      byte_size: int | None = None,
                      byte_digest: str | None = None) -> dict[str, Any]:
    """May the caller download this attachment, and what do they get?

    The attachment is filed under a submission. The submission's assignment
    names the course, and the course is where the right lives: a caller who
    holds `manage_grades` on that course may download the file, and a
    caller who does not may not.

    That is Canvas' own rule, not an invention here: `submission.rb` grants
    `:download` on a submission's files to a caller who holds
    `manage_grades` on the assignment's context
    (`app/models/submission.rb`, the `given do |user, session|` branch that
    ends in `can :download`). The submitter is granted `:read_grade` on
    their own submission, which is not the download right. The port states
    the same thing from its side: `manage_grades` is true for a teacher or a
    TA (`migration/crates/star-permissions/src/registry.rs`).

    One condition of the Rails rule is not checked here: Canvas also
    requires the assignment to be published, and the synthetic source
    carries no publication state for an assignment. The check therefore
    covers the right, not the publication.

    A denied caller gets no bytes and no digest -- only the reason. That is
    the part worth proving: a refusal that still returned the size and the
    digest of the file would leak it.
    """
    denied = {"allowed": False, "reason": "", "size": None, "digest": None}
    if attachment.get("context_type") != "Submission":
        return {**denied,
                "reason": f"the attachment's context is "
                          f"{attachment.get('context_type')!r}, and this "
                          f"import path carries submission attachments only"}
    submission = submissions.get(attachment.get("context_id"))
    if submission is None:
        return {**denied,
                "reason": f"the attachment names submission "
                          f"{attachment.get('context_id')}, which is not "
                          f"persisted"}
    assignment = assignments.get(submission.get("assignment_id"))
    if assignment is None:
        return {**denied,
                "reason": f"submission {attachment.get('context_id')} names "
                          f"assignment {submission.get('assignment_id')}, "
                          f"which is not persisted"}
    course_id = assignment.get("course_id")
    for enrollment in enrollments:
        if enrollment.get("course_id") != course_id:
            continue
        if enrollment.get("user_id") != caller_id:
            continue
        role_type = enrollment.get("type")
        role = enrollment.get("role")
        if role_type in GRADER_ROLE_TYPES or role in GRADER_ROLES:
            return {"allowed": True,
                    "reason": f"the caller holds manage_grades on course "
                              f"{course_id} through a {role_type or role} "
                              f"enrollment",
                    "size": byte_size,
                    "digest": byte_digest}
    return {**denied,
            "reason": f"the caller holds no manage_grades on course "
                      f"{course_id}, so the download is refused"}
