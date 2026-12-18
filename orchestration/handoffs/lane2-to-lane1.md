# Lane 2 → lane 1: three `star-files` routes that live in your crate

**From:** lane 2 (`sprint/p6-rest-authz`), wave 2, base `main` @ `8ae4a6cc`.
**Pinned Canvas:** `1c9f0bb8013ed69c4f2efe11fd483025469b7e6c` (`canvas-src/`).

Three of lane 2's cases are served by `migration/crates/star-files/src/lib.rs`,
which lane 1 owns. Lane 2 did not edit that file. Here is what each case
needs, with Canvas' behaviour at the pin.

---

## 1. `files-get-folders-files` — `GET /api/v1/folders/7/files`

* Recorded answer: **200**, body `[]`
  (`migration/rust/app-cases/http/files-get-folders-files.toml`).
* Port answer: **403**.

### Where the port goes wrong

`migration/crates/star-files/src/lib.rs:3428` `list_folder_files`:

```rust
let folder = fetch_folder(&state.db, folder_id).await?.ok_or(ApiError::NotFound)?;
let course_id = folder_course_id(&folder)?;          // <- 403 here
let allowed = user_enrolled_or_admin(&state.db, auth.id, course_id, &auth.role).await?;
```

and `migration/crates/star-files/src/lib.rs:408` `folder_course_id`:

```rust
fn folder_course_id(folder: &FolderRow) -> Result<i64, ApiError> {
    if folder.context_type != "Course" {
        return Err(ApiError::Forbidden);
    }
    Ok(folder.context_id)
}
```

**Folder 7 is an ACCOUNT folder**, not a course folder — the seed's `folders`
row 7 is `context_type "Account", context_id 1`
(`migration/tools/parity/replay-seed.json`). So the port refuses the request
before it ever asks about the caller's rights.

### Canvas' behaviour

* Route: `config/routes.rb:2277` —
  `get "folders/:id/files", controller: :files, action: :api_index`.
* `app/controllers/files_controller.rb:353-360`:

```ruby
def api_index
  get_context
  verify_api_id unless @context.present?
  @folder = Folder.from_context_or_id(@context, params[:id])
  return unless authorized_action(@folder, @current_user, :read_contents)
```

* The Folder policy (`app/models/folder.rb:603-617`) grants `:read_contents`
  when the folder's **CONTEXT** grants `:read_files` — and the context of an
  account folder is the ACCOUNT, not a course.
* The Account grants `:read_files` to its admins
  (`app/models/account.rb:1712-1738`) and to a user who is an admin of one of
  its courses (`:1755-1757`).

### The patch

Resolve the folder's CONTEXT (`Course` / `Group` / `Account` / `User`) and
check the context's `:read_files` instead of refusing every non-course folder.
`folder_course_id` is used by other handlers; give the folder listing its own
context resolver rather than changing the shared helper.

### A caveat that is NOT lane 1's to fix

The seed's `account_users` keeps exactly ONE row (account 6, user 1, admin)
while the seed's accounts are 1, 4, 5, 6 and 7. If the oracle's account 1 had
the replay actor as an AccountUser, the dump dropped it
(`migration/tools/parity/dump_oracle_seed.py:98-106`, `:390`) and no port
change can reproduce the 200. That is written up for the coordinator in
`orchestration/handoffs/lane2-to-coordinator.md`; it is the same class of gap
as the group-wiki page.

---

## 2. `folders-post-folders-copy-file` — `POST /api/v1/folders/1/copy_file`

* Recorded answer: **400**, body `{"message":"source_file_id must be provided"}`
* Port answer: **415** (and, once the extractor is fixed, **403**).

### Where the port goes wrong

`migration/crates/star-files/src/lib.rs:4540` `copy_file_to_folder`:

```rust
    Json(payload): Json<CopyFileRequest>,          // <- 415: no body, no content type
) -> Result<Json<AttachmentResponse>, ApiError> {
    ...
    if !allowed { return Err(ApiError::Forbidden); }        // <- the permission runs first
    let source_file_id = payload.source_file_id
        .ok_or(ApiError::BadRequest("source_file_id is required".into()))?;
```

Three differences from Canvas:

1. `Json<T>` answers **415** before the handler runs. The recorded request
   carries **no body and no Content-Type**, so the handler must run: use
   `ApiJson<T>` (`star-common`), the sanctioned fix
   (`docs/knowledge/traps/axum-json-extractor-415.md`).
2. Canvas checks the **parameter first** and the permission second
   (`app/controllers/folders_controller.rb:671-676`):

   ```ruby
   def copy_file
     unless params[:source_file_id].present?
       return render json: { message: "source_file_id must be provided" }, status: :bad_request
     end

     @dest_folder = Folder.find(params[:dest_folder_id])
     return unless authorized_action(@dest_folder, @current_user, :manage_contents)
   ```

3. The body is `{"message": "..."}` — a plain `message` key, NOT the port's
   `{"errors":[{"message":"..."}]}`. Use `ApiError::canvas_message(status,
   message)` (the same helper `star-pages` uses for Canvas' `head :not_found`
   body).

### The patch

```rust
    ApiJson(payload): ApiJson<CopyFileRequest>,
) -> Result<Json<AttachmentResponse>, ApiError> {
    // Canvas checks the parameter BEFORE the permission
    // (canvas-src/app/controllers/folders_controller.rb:671-676).
    let Some(source_file_id) = payload.source_file_id else {
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "source_file_id must be provided",
        ));
    };
    ... // then the permission, as now
```

`CopyFileRequest` needs `#[derive(Default)]` for `ApiJson`.

---

## 3. `folders-post-folders-copy-folder` — `POST /api/v1/folders/1/copy_folder`

* Recorded answer: **400**, body `{"message":"source_folder_id must be provided"}`
* Port answer: **415** (and, once the extractor is fixed, **403**).

Identical shape, in `migration/crates/star-files/src/lib.rs:4648`
`copy_folder_to_folder`. Canvas' order
(`app/controllers/folders_controller.rb:728-733`):

```ruby
def copy_folder
  if params[:source_folder_id].blank?
    return render json: { message: "source_folder_id must be provided" }, status: :bad_request
  end

  @dest_folder = Folder.find(params[:dest_folder_id])
  return unless authorized_action(@dest_folder, @current_user, :manage_contents)
```

Note `blank?` (not `present?`): an empty string is blank too, so
`"source_folder_id": ""` is the same 400.

### The patch

```rust
    ApiJson(payload): ApiJson<CopyFolderRequest>,
) -> Result<Json<FolderResponse>, ApiError> {
    let Some(source_folder_id) = payload.source_folder_id.filter(|id| *id > 0) else {
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "source_folder_id must be provided",
        ));
    };
    ... // then the permission, as now
```

`CopyFolderRequest` needs `#[derive(Default)]` for `ApiJson`.

---

## Both copy routes: the permission itself

Canvas authorizes `:manage_contents` on the **destination folder**
(`app/controllers/folders_controller.rb:673` and `:732`), and the Folder
policy grants it through the context's
`:manage_files_add` / `:manage_files_delete` / `:manage_files_edit`
(`app/models/folder.rb:619-632`). The port's `user_has_granular_file_perm` on
the destination's COURSE is the right idea, but it cannot resolve a
destination folder that is not course-scoped — the same `folder_course_id`
limitation as case 1 above.

## What lane 2 did

Nothing in `star-files` beyond `migration/crates/star-files/src/file_gaps.rs`
(POST `/files/capture`, which is lane 2's file) — see lane 2's PR for that
one. The three routes above are untouched and still need the patches written
here. Both sides of every authorization change must be proven: the allowed
request answers what Canvas answers, and the denied request (wrong role, wrong
tenant) stays denied with Canvas' exact status and body, and changes no
state.
