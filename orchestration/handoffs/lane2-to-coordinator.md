# Lane 2 → coordinator: the group-wiki 403s are a SEED gap, and the port needs a group-scoped page table

**From:** lane 2 (`sprint/p6-rest-authz`), wave 2, base `main` @ `8ae4a6cc`.
**Pinned Canvas:** `1c9f0bb8013ed69c4f2efe11fd483025469b7e6c` (`canvas-src/`).

## The PROOF: the live oracle, booted with the committed seed, does not answer 200 either

Lane 2 ran the pinned Canvas live, against the committed seed, for this case:

* workflow run: `rails-oracle-bootstrap.yml`, `case=wiki-pages-api-get-groups-pages-409.toml`
* run: **https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50383100122**
* artifact `oracle-equivalence.json`:

```json
{ "case": "wiki-pages-api-get-groups-pages-409",
  "verdicts": [
    { "backend": "Rust",         "status": 403, "result": "mismatch" },
    { "backend": "Rails",        "status": 404, "result": "mismatch" },
    { "backend": "Rust-vs-Rails","status": 403, "result": "mismatch",
      "differences": ["status: different",
                      "$: missing fields ['status'], extra fields []",
                      "$.errors[0].message: different"] }
  ] }
```

Three ways, one answer:

| side | status for `GET /api/v1/groups/1/pages/front-page` |
|---|---|
| the **recording** (the corpus) | **200**, with the page body |
| the **live Rails oracle** (the pinned Canvas, the committed seed) | **404** |
| the **port** | **403** |

**The recording is not reproducible from the committed fixture — by the port OR
by the oracle.** Read the oracle's seed summary before reading anything else
into its 404 (`artifacts/rails-oracle-bootstrap-55/seed-summary.json`): the
oracle's seeder **skips** `pages`, `page_revisions`, `groups`,
`group_categories`, `group_memberships`, `folders`, `files`,
`external_tools`, `lti_registrations`, `role_overrides`, `rubrics`,
`submissions`, `assignments`, `discussion_topics`, `versions` … ("the pilot
listing case does not read this table"). The oracle therefore has neither the
group nor the group page, and Canvas answers its generic
`404 {"errors":[{"message":"The specified resource does not exist."}]}`.

**So the oracle's 404 is a fact about the REDUCED oracle fixture, not a
verdict on the port.** It says the recorded case needs rows the committed
fixture does not carry — which is the same conclusion the seed says directly,
and the seed is the stronger evidence because the PORT is seeded from
`replay-seed.json` in full.

The PORT's fixture is richer than the oracle's: the port seeds every table in
`replay-seed.json`, so the port HAS group 1 — but still not the page. For the
port's own fixture, Canvas answers **404 `{"message":"page not found"}`** (the
page lookup precedes the authorization,
`app/controllers/wiki_pages_api_controller.rb:187` and `:776-784`), and the
port answers 403. So the port is wrong in a second, independent way — and
that part IS a port fix.

### The same probe for `files-get-folders-files`

`gh workflow run rails-oracle-bootstrap.yml -f "case=files-get-folders-files.toml"`
→ run **https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50383107476**:
**Rust 403, Rails 404, recording 200** — the same shape, and the oracle's
seeder skips `folders` and `files` too. See the lane-1 handoff for the
port-side patch.

## The short answer

**The SEED is at fault for the recorded group page, and the port is at fault
for a second, independent thing: the status it answers for a group page that
does not exist.**

The recorded request is for the group's front page, `url = "front-page"`,
`page_id = 6`, body `"Parity group front page."`. The committed replay seed
does not contain that row, so the port cannot answer the recording. The port's
**403** is not Canvas' answer either: for the fixture the port IS seeded with,
Canvas answers **404 `{"message":"page not found"}`** — the page lookup runs
BEFORE the authorization. So there is nothing to "relax": the fix is the seed
(on the coordinator's side) plus the port's group-page support (below).

**No authorization was widened.** The port still refuses a caller without the
group's read right, and the group's `read` right is still resolved the way
Canvas resolves it.

## The evidence

### 1. The seed has no group page

`migration/tools/parity/replay-seed.json`:

| table | rows |
|---|---|
| `pages` | ONE row: `id 5, course_id 1, title "Front Page", body "Parity front page.", url "front-page"` — a **course** page |
| `page_revisions` | ONE row: `id 1, page_id 5, revision_id 1` |

There is no row `id 6`, and no `group_pages` table at all. The recorded case
wants `page_id 6` with the body `"Parity group front page."`
(`migration/rust/app-cases/http/wiki-pages-api-get-groups-pages-409.body`).

### 2. The dump tool is what dropped it — and it drops the context type

`migration/tools/parity/dump_oracle_seed.py`:

* `:361-372` — the `pages` spec dumps Canvas' `wiki_pages` as
  `id, context_id AS course_id, title, body, url, workflow_state,
  editing_roles, <front_page>, created_at, updated_at`.
  **`context_type` is not carried**, so a GROUP page (`context_type = "Group"`)
  and a COURSE page (`context_type = "Course"`) are indistinguishable once
  they are in the `pages` table — the group id would land in `course_id`.
* `:413-414` — `KEEP_IDS = {..., "pages": [5], "page_revisions": [1]}`. The
  group page (id 6) and its revision are **not** in the keep list, so they were
  never dumped.

So the seed gap is a DUMP-TOOL gap: the keep list was written for the course
page, and the column mapping loses the context type.

### 3. The port cannot hold a group page at all

`migration/crates/star-db/migrations/0001_core_schema.sql:64-71`:

```sql
CREATE TABLE IF NOT EXISTS pages (
    id         BIGSERIAL PRIMARY KEY,
    course_id  BIGINT NOT NULL REFERENCES courses(id) ON DELETE CASCADE,
    ...
```

`course_id` is `NOT NULL`, so a group page (no course) cannot be stored. That
is why the port's group wiki routes are a deliberate "declined" stance today
(`migration/crates/star-pages/src/lib.rs:1766-1895`).

### 4. What Canvas answers for the fixture the port is seeded with

`app/controllers/wiki_pages_api_controller.rb`:

* `:185` `before_action :require_context` — resolves the group (404 if the
  group does not exist). It does **not** check a permission.
* `:186` `before_action :get_wiki_page` — finds the page, or BUILDS an empty
  one.
* `:187` `before_action :require_wiki_page` — **404
  `{"message":"page not found"}`** when the page was not found
  (`:776-784`).
* `:451-454` `def show` — `authorized_action(@page, @current_user, :read)`,
  the 403, and it runs **after** the 404.

So with the seed as committed, Canvas answers **404 page not found** for
`GET /api/v1/groups/1/pages/front-page`, and the port answers 403. The
recording says 200 because it was taken against an oracle whose group 1 DID
have that page.

### 5. Canvas' authorization for the group page — for when the row is there

* `app/models/wiki_page.rb:414-446` — the page's `read` policy:
  `published? && wiki.grants_right?(user, session, :read)`.
* `app/models/wiki.rb:143-176` — the Wiki's `:read` is
  `context.grants_right?(user, session, :read)`, and for a group page the
  Wiki's context is the **GROUP**.
* `app/models/group.rb:662` — the Group's `:read` is
  `!non_collaborative? && (context.is_a?(Account) || context&.grants_right?(user, session, :read) || false)`.
  The seeded group 1 has `context_type "Course", context_id 1`
  (`replay-seed.json`), so it is the course's `:read` that decides.
* The replay actor is a **teacher in course 1** (`enrollments` row 9,
  `TeacherEnrollment`, active) and an **admin of account 6**
  (`account_users` row 1), so course 1 grants it `:read` and Canvas answers
  **200**.

**This is the same conclusion wave 1 reached** — the actor is an account
admin — but it does not make the recorded page reproducible, because the
recorded page is not in the fixture.

## What the coordinator has to change (the seed side — NOT lane 2's files)

`migration/tools/parity/` is shared, so lane 2 did not touch it. The change
belongs in the DUMP TOOL and the seed must be re-dumped from it; hand-editing
`replay-seed.json` is forbidden by the ledger.

1. **`dump_oracle_seed.py` — carry the context type.** The `pages` spec must
   keep `context_type` (and either the context id or a separate group id), so
   a GROUP page is not dumped as a course page. The port's `pages` table has
   `course_id NOT NULL`, so a group page needs its own table or a nullable
   context id — see the port-side note below.
2. **`dump_oracle_seed.py` — keep the group page.** `KEEP_IDS["pages"]` must
   include `6`, and `KEEP_IDS["page_revisions"]` the revision of page 6 (the
   recording's revision number is 1 — `wiki-pages-api-get-groups-pages-revisions-411`
   asks for `/revisions/1` and the recorded body carries
   `"revision_id": 1`).
3. **Re-dump** `replay-seed.json` from the tool and commit the re-dumped
   seed. The group page's row is: `id 6`, `group 1`, `title "Front Page"`,
   `body "Parity group front page."`, `url "front-page"`,
   `workflow_state "published"`, `editing_roles "teachers"`,
   `front_page true`, `created_at`/`updated_at` `2026-11-27T12:16:10Z`
   (`wiki-pages-api-get-groups-pages-409.body`).

## What the PORT still needs (lane 2's side — the next step, not done here)

The port cannot serve a group page until it can hold one, and its group wiki
routes cannot answer the recorded 200 until it does. The work is:

1. **A group-scoped page table** (migration `0291` is reserved for this lane).
   The port's `pages.course_id` is `NOT NULL`, so the additive shape is a
   separate table (e.g. `group_pages` + `group_page_revisions`) rather than
   relaxing the course table — that keeps every course page query untouched.
2. **Canvas' wiki page JSON shape for group pages.** The recorded body is
   `wiki_page_json` (`lib/api/v1/wiki_page.rb:33-104`): `url, title,
   created_at, editing_roles, page_id, last_edited_by, published,
   hide_from_students, front_page, html_url, todo_date, publish_at,
   updated_at, locked_for_user, body`. The port has no such typed body yet
   (`last_edited_by` appears nowhere in the crates) and the body is compared
   as TEXT, so it must be a typed struct in Canvas' key order.
3. **The routes**, in Canvas' order (`require_context` → the page lookup →
   `require_wiki_page`'s 404 → `authorized_action`'s 403):
   `GET /groups/{id}/pages`, `GET /groups/{id}/pages/{url}`,
   `GET .../revisions`, `GET .../revisions/{id}`, `GET .../revisions/latest`,
   `POST .../revisions`, `PUT /groups/{id}/pages/{url}`,
   `PUT /groups/{id}/front_page`.

Until (1) and (2) land, the group wiki cases cannot pass **whatever the
seed says** — and lane 2 did not make them pass by widening any permission.

### The one port-side change in this family that lane 2 did NOT make, and why

For the fixture the port IS seeded with, Canvas answers **404
`{"message":"page not found"}`** for a group page that does not exist, and the
port answers **403**. That is a real port defect and it is small: the group
wiki READ routes (`show`, `revisions`, `show_revision`, `revisions/latest`)
should resolve the page first and answer the 404, and only then authorize.

Lane 2 left it alone on purpose. The port's schema holds no group page at
all, so the route would answer 404 for EVERY caller — including a caller who
may not read the group — and the "denied side" could then no longer be told
apart from the "allowed side" (both 404). Canvas draws that line with a page
that exists; the port has none. Changing the 403 to a 404 without the
group-page table would make the port's answer less precise, not more, so the
table (1) and the body shape (2) come first.

## A THIRD seed gap lane 2 hit: the course create's `enrollment_term_id`

`POST /api/v1/accounts/6/courses` (the 415 case lane 2 fixed) records
`"enrollment_term_id": 6`. The port resolves that term the way Canvas does
(`migration/crates/star-courses/src/lib.rs:1168-1244`:
`self.enrollment_term ||= root_account.default_enrollment_term`, i.e. the root
account's active `Default Term`), and it **creates** one when there is none.

**The seed carries no `enrollment_terms` table at all** — the dump tool's table
list (`migration/tools/parity/dump_oracle_seed.py`) has no `enrollment_terms`
entry, and `KEEP_IDS` has no `enrollment_terms` key — while the seed's
`courses` rows already point at term 6. So the port's freshly created course
gets whatever id the sequence hands out (1 on an empty table), not 6.

**The rule this exposes:** the dump keeps the tables the recorded **requests**
read. A recorded **response** can depend on a row the request never names —
here the account's Default Term, there the group's wiki page. The dump's keep
list has to cover both.

The port-side part of this case is done in lane 2 (the extractor, the 200, the
account-admin permission, Canvas' `assert_defaults`, and the `created` →
`unpublished` workflow state). What is left is the seed's Default Term (id 6,
root account) — lane 2 did not touch the seed.

## One more port-wide deviation the 415 family hit: the bare `application/json`

`files-post-files-capture` is Canvas' `head :not_found`
(`app/controllers/files_controller.rb:1096-1100`): a **404 with an empty
body**. The recorded answer carries `content-type: application/json` — the
BARE media type, with no charset — while the port answers
`application/json; charset=utf-8`.

**This is not one case.** Four recorded cases carry the bare form
(`files-post-files-capture`, `files-get-files-create-success`,
`files-post-files-create-success`,
`users-put-users-text-editor-preference`); the other 441 carry the charset
form. Rails' `head` renders the bare type; `render json:` renders the type
with the charset (`config/initializers/json.rb:24`).

The port cannot reproduce the bare form today, and the fix is NOT a one-liner
in a handler: `star-canvas-response`'s middleware rewrites EVERY JSON content
type to the charset form
(`migration/crates/star-canvas-response/src/lib.rs:717-727`,
`canvas_content_type`), and axum's `Json` responses set the bare type — so
leaving the handler's content type alone would break the 441 cases that pass
today. The rule that would reproduce Canvas is the one the middleware can
actually see: **a JSON answer with an EMPTY body keeps the bare media type
(a `head`), and a JSON answer with a body carries the charset (a `render`)**.
The middleware buffers the body, so it knows which of the two it is.

Lane 2 did not make that change: `star-canvas-response` is not in this lane's
file ownership, and the rule touches every answer the port gives. It is
written up here for the coordinator to route.

Lane 2's part of the capture case IS done: the route answers 404 with an
empty body and the API content type, so it is not mistaken for Canvas' HTML
error page (`text/html`, `cache-control: no-store`).

## TWO more seed gaps the fresh replay report named

Both are cases lane 2 fixed on the port side, and both now fail on ONE field
that the seed cannot carry:

* **`courses-put-courses-settings`** — the port's answer differs from the
  recording in exactly one field: `use_default_discussion_settings` (the
  recording says `false`, the port says `true`). The port's
  `CourseSettings::default()` is the value a course with NO settings row
  gets, and **the seed carries no `course_settings` table**, so course 1's
  settings are the defaults rather than the recorded row. The seed's
  `courses` rows already point at their term (6) and the recording's
  settings answer names the rest — the dump has to carry the row.
* **`external-tools-put-courses-external-tools`** — the port's answer differs
  in exactly one field: `custom_fields` (the recording says `null`, the port
  says `{}`). The seed's `external_tools` spec has no `custom_fields`
  column, so the port's row gets the column default
  (`custom_fields JSONB NOT NULL DEFAULT '{}'::jsonb`,
  `migration/crates/star-db/migrations/0085_external_tools.sql:35`) — Canvas's
  own column has the same default
  (`db/migrate/20101210192618_init_canvas_db.rb:3426`), but the ORACLE's tool
  row carried a NULL, which the recording shows. Reproducing it needs the
  dump to carry the column AND the port's column to be nullable (the port's
  `ExternalToolRow.custom_fields` is a non-`Option` `Value`, so a NULL would
  not decode).

**The pattern is the same in all three cases:** the dump keeps the tables the
recorded **requests** read, and a recorded **response** can depend on a row
the request never names — the account's Default Term, the course's settings,
the tool's custom fields, the group's wiki page.

## The OTHER 200→403 in this family: `files-get-folders-files`

`GET /api/v1/folders/7/files` → Canvas 200 `[]`, port 403. Folder 7 is an
**Account** folder (`context_type "Account", context_id 1` in the seed).
Canvas' answer comes from `files#api_index`
(`app/controllers/files_controller.rb:353-360`):
`authorized_action(@folder, @current_user, :read_contents)`, and the Folder
policy grants `:read_contents` when the CONTEXT grants `:read_files`
(`app/models/folder.rb:603-617`) — an Account grants `:read_files` to its
admins (`app/models/account.rb:1712-1738`).

**The seed's `account_users` keeps ONE row** (`account_users` row 1: account 6,
user 1, admin) while the seed's accounts are 1, 4, 5, 6 and 7
(`dump_oracle_seed.py:98-106`, `:390`). If the oracle's account 1 had the
replay actor as an AccountUser, the dump dropped it and the port cannot
reproduce the 200. That is the same class as the group-page gap, and it needs
the same look at the dump tool's keep list.

Lane 2 did not change any of this; the port-side patch for the folder route
is handed to lane 1 (see `lane2-to-lane1.md`).
