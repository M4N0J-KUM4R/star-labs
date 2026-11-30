---
tags: [trap, permissions, files]
---
# Trap: uploader identity is not file-delete authorization

**Status: FIXED for `DELETE /files/{id}`** (`star-files` delete policy now
runs through the shared evaluator), for the course listing and the
course-scoped show, which Canvas scopes through the same polymorphic
context association (`context.attachments`, `scoped_to_user.rb:31-33`) —
a folder-context file is invisible to both — and for the unscoped read
paths (`GET`/`POST /files/{id}` and the bytes at `/files/{id}/download`),
which now evaluate Canvas' attachment-read policy through the same
context resolution (`attachment.rb:1495-1554` via
`attachment_helper.rb:157-179`; the recorded `files-get-files` case pins
the 200 shape).

**Symptom.** The recorded case `files-delete-files`
(`migration/rust/app-cases/http/files-delete-files.toml`): Canvas answered
`401 {"message":"Unauthorized to delete this file"}` for `DELETE
/api/v1/files/7`; the port answered `204` and destroyed the file. The caller
was the file's uploader *and* an active teacher of the file's course — the
port's `is_uploader || teacher` check could only say yes.

**Cause.** Canvas never asks who uploaded the file. `files#destroy` asks
`can_do(@attachment, @current_user, :delete)`
(`app/controllers/files_controller.rb:1453`), and the Attachment policy
(`app/models/attachment.rb:1501-1506`) grants `:delete` only when **the
attachment's context** grants `manage_files_delete` — plus not
submission-associated, plus the folder allowing `manage_contents`. The
recorded attachment's context was a **Folder** (`attachments.context_type =
'Folder'`), and Canvas' Folder policy (`app/models/folder.rb:596-635`)
declares `:read`, `:read_contents`, `:read_as_admin`, `:create`, `:update`,
`:delete`, `:manage_contents` — `manage_files_delete` is not among them, so
`grants_right?` on a Folder fails for *every* caller, uploader included.

**The status ladder** (`files_controller.rb:1453-1474`): allowed → 200 with
the destroyed attachment's JSON (not 204); denied but submission-associated
(`attachment_associations` row with a `Submission` context) → 403 "Cannot
delete a file that has been submitted as part of an assignment"; anything
else → 401 "Unauthorized to delete this file".

**Fix.** `star-files` resolves the attachment's Canvas context from
`files.context_type`/`context_id` (migration 0231's Canvas columns; NULL
reads as Course — the port's files are course files by construction) and
evaluates `manage_files_delete` through the shared permission layer
(`star_permissions::can`). Folder and unknown contexts deny. The replay seed
now carries the oracle's `context_type` (`tools/parity/replay-seed.json`),
and `dump_oracle_seed.py` dumps it for future recordings.

**The trap inside the trap.** A bespoke check that happens to answer "yes"
for the same callers the policy allows is still wrong: it answers "yes" for
the callers the policy *denies* — and the only way to notice is a recorded
case whose actor sits exactly there (the uploading teacher of a
folder-context file). The read side had its own spelling of this: the old
`GET /files/{id}` granted the read whenever the **file's id** happened to
equal the **caller's user id** — `is_uploader = file.id == auth.id`, an id
collision dressed up as authorization. Canvas denies an authenticated
reader with 403 `{"status":"unauthorized","errors":[{"message":"user
not authorized to perform that action"}]}`
(`lib/authentication_methods.rb:413-426`), and the denial carries neither
the file's bytes nor a download URL.

**For handlers that need a permission** (agent 5, submissions): call the
shared evaluator — `star_permissions::can(db, user_id,
&PermissionContext::Course { course_id }, "permission_name")` (or
`require`/`require_any` for a 403) — and keep Canvas' check order: the first
check that denies decides 401 vs 403 vs 404. Never gate on
`AuthUser.role` or uploader/user id equality; the grant comes from
enrollments, account memberships and role overrides, which only the
evaluator resolves. See [[canvas-permission-order]] and
[[account-gated-permissions]].

**Related.** [[canvas-permission-order]], [[account-gated-permissions]],
[[role-model-vs-canvas-role-overrides]].
