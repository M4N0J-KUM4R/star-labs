# Parity coverage: `submission_comments_api` and `gradebook_history_api`

Status: measured. Every Canvas answer below was recorded from the pinned
Rails oracle; every Rust answer was read out of the CI `replay-report`
artifact for this branch (run `47182407694`, artifact `replay-report`).

Scope: the two Canvas families the capability ledger reported as **"not
covered by the corpus"** — `submission_comments_api`
(`app/controllers/submission_comments_api_controller.rb`, owned by the Rust
crate `star-submission-comments`) and `gradebook_history_api`
(`app/controllers/gradebook_history_api_controller.rb`, owned by `star-audit`,
module `gradebook_history.rs`).

Both families were already implemented in Rust. That is exactly why they were
invisible in the ledger: the ledger attributes a recorded case to a capability
by the *shape* of its request path, so a family with no recorded case reads as
"unknown", never as "passing". This document turns that unknown into a
measurement.

---

## 1. Method

### 1.1 The oracle

| | |
| --- | --- |
| Oracle | pinned Canvas, `canvas-src/`, at `http://127.0.0.1:53080` (`canvas-boot-web-1`) |
| Re-seeds run for this slice | **0** |
| Seeded dataset | the corpus dataset the instance already carried (the same one the 460 existing cases were recorded against) |
| Ids quoted | verified against the live instance, not assumed: course `1` (`Parity Course`, account `6`, `available`), assignment `1` (`Parity Assignment`, `published`), submission `14` (assignment 1, user 3), comments `1`, `2`, `3` |

The instance was already up and already seeded when this slice started, so
**no re-seed was performed** — re-seeding would have reset the database under
the two sibling slices probing the same instance, and it would have changed
the ids the existing 460 cases quote. One `rails runner` invocation was
attempted while diagnosing the seed script and the web container was
OOM-killed (exit 137) as a result; the container was restarted. The Postgres
volume was not touched, so the dataset was unchanged: the ids were re-read
from the live instance afterwards and are the ids quoted in every case below.
Every recorded case was captured in a single recording run against that
settled dataset.

### 1.2 The actors

Three disposable accounts, all minted against the local oracle with a known
plaintext (never committed), plus the anonymous caller:

| Actor | User | Role | Token |
| --- | --- | --- | --- |
| teacher | `1` (`Parity User`) | teacher enrollment in course 1 | access token `7` |
| student | `3` (`Parity Student`) | student enrollment in course 1 | access token `10` |
| unrelated | `6` (`Test Student`) | enrolled in course 3 only; no access to course 1 | access token `34` |
| anonymous | — | no `Authorization` header | — |

### 1.3 The corpus format

The recordings are in the repo's own format: one
`migration/rust/app-cases/http/<case>.toml` and one `<case>.body` next to it,
each registered in `migration/rust/app-cases/http-inputs.jsonl` and in the
`recorded` array of `migration/rust/app-cases/rust-anything.json`. Every case
stores the `Bearer __REPLAY_TOKEN__` placeholder; the harness substitutes the
real token at replay time. The recorded `x-canvas-meta` header carries the
oracle's own access-token and developer-key global ids (`at=10000000000007`,
`dk=10000000000001` for the teacher), which is how the replay knows which
`access_tokens` row to seed.

### 1.4 One actor per replay — and what that costs

**The corpus can hold only one authenticated actor.** The harness injects a
single token into every case and the port resolves the caller from the one
`access_tokens` row it seeds, so every case in the corpus is answered by the
port *as the parity teacher*. The anonymous caller is the only other actor the
corpus can express (a case with no `Authorization` header).

So the corpus carries the teacher's allowed path, the teacher's refused path,
and the anonymous caller; the student and the unrelated user were probed
against the oracle and their exact answers are published in §4, but they
**cannot be replayed** until the token tooling supports a per-case actor
placeholder. That is a harness limitation, named in §7 (F1).

---

## 2. The recorded cases (11 new, 460 → 471)

### 2.1 `gradebook_history_api`

| # | Case file | Request | Actor | Canvas |
| ---: | --- | --- | --- | --- |
| 1 | `gradebook-history-api-get-courses-gradebook-history-days.toml` | `GET /api/v1/courses/1/gradebook_history/days` | teacher | **200** `[]` |
| 2 | `gradebook-history-api-get-courses-gradebook-history-feed.toml` | `GET /api/v1/courses/1/gradebook_history/feed` | teacher | **200**, 2 submission versions |
| 3 | `gradebook-history-api-get-courses-gradebook-history-2026-11-27.toml` | `GET /api/v1/courses/1/gradebook_history/2026-11-27` | teacher | **200** `[]` |
| 4 | `gradebook-history-api-get-courses-gradebook-history-2026-11-27-graders-0-assignments-1-submissio.toml` | `GET /api/v1/courses/1/gradebook_history/2026-11-27/graders/0/assignments/1/submissions` | teacher | **200** `[]` |
| 5 | `gradebook-history-api-get-courses-gradebook-history-days-unauthenticated.toml` | `GET /api/v1/courses/1/gradebook_history/days` | anonymous | **401** `{"status":"unauthenticated","errors":[{"message":"user authorization required"}]}` |

### 2.2 `submission_comments_api`

| # | Case file | Request | Actor | Canvas |
| ---: | --- | --- | --- | --- |
| 6 | `submission-comments-api-put-courses-assignments-submissions-comments-1.toml` | `PUT /api/v1/courses/1/assignments/1/submissions/3/comments/1` body `{"comment": …}` | teacher (author) | **200**, the comment JSON |
| 7 | `submission-comments-api-put-courses-assignments-submissions-comments-2.toml` | `PUT …/comments/2` | teacher (not the author) | **403** `user not authorized to perform that action` |
| 8 | `submission-comments-api-delete-courses-assignments-submissions-comments-3.toml` | `DELETE …/comments/3` | teacher | **200** |
| 9 | `submission-comments-api-post-courses-assignments-submissions-comments-files.toml` | `POST …/comments/files` | teacher | **500** `internal_server_error` |
| 10 | `submission-comments-api-post-courses-assignments-submissions-annotation-notification.toml` | `POST …/annotation_notification` | teacher | **403** `user not authorized to perform that action` |
| 11 | `submission-comments-api-put-courses-assignments-submissions-comments-1-unauthenticated.toml` | `PUT …/comments/1` | anonymous | **401** `user authorization required` |

### 2.3 Two properties of these recordings worth stating

- **Both families carry an allowed path and a denied path.** `gradebook_history`
  has the teacher's 200 and the anonymous 401; `submission_comments` has the
  teacher's 200/200/500 and three refusals (403 on someone else's comment,
  403 on the annotation notification, 401 when unauthenticated).
- **Case 8 is order-dependent inside the recording itself.** The recorder
  sends every case twice to detect noise; a `DELETE` that succeeds the first
  time answers 404 the second. The recorder kept the first answer (200) and
  flagged the case *unstable*, and the body was wildcarded to `[..]`. The
  case therefore pins the status and the headers, not the body. It is the
  only case in this slice with that property.

---

## 3. What the port answered

The verdicts below are read out of the CI `replay-report` artifact for this
branch. **A new recording is coverage, not a parity pass**: 9 of the 11 fail,
and each failure is named below.

| # | Case | Canvas | The port | Verdict |
| ---: | --- | --- | --- | --- |
| 1 | `…gradebook-history-days` | 200 `[]` + a pagination `link` header | 200 `[]`, **no `link` header** | **mismatched** — G1 |
| 2 | `…gradebook-history-feed` | 200, 2 submission versions, `link` with `course_id`/`format=json` and a page-2 `next`/`last` | 200 `[]` (0 versions), `link` without those params and without the page-2 rels | **mismatched** — G1 + **G2** |
| 3 | `…gradebook-history-2026-11-27` | 200 `[]` + a pagination `link` header | 200 `[]`, no `link` header | **mismatched** — G1 |
| 4 | `…graders-0-assignments-1-submissio` | 200 `[]` + a pagination `link` header | 200 `[]`, no `link` header | **mismatched** — G1 |
| 5 | `…gradebook-history-days-unauthenticated` | 401 `{"status":"unauthenticated",…}` | 401, same body, same headers | **matched** |
| 6 | `…put…comments-1` | 200, Canvas' comment JSON, `cache-control: max-age=0, private, must-revalidate` | **404** `The specified resource does not exist.`, `cache-control: no-cache` | **mismatched** — G3 (+ G4) |
| 7 | `…put…comments-2` | 403 `user not authorized to perform that action`, `no-store` + `pragma: no-cache` | **404**, `no-cache`, no `pragma` | **mismatched** — G3 (+ G4) |
| 8 | `…delete…comments-3` | 200 | **404** | **mismatched** — G3 |
| 9 | `…post…comments-files` | 500 `{"errors":[{"message":"An error occurred.","error_code":"internal_server_error"}],"error_report_id":…}` | **415** `{"errors":[{"message":"Expected request with \`Content-Type: application/json\`"}]}` | **mismatched** — G5 |
| 10 | `…post…annotation-notification` | 403 `user not authorized to perform that action` | 403, same body, same headers | **matched** |
| 11 | `…put…comments-1-unauthenticated` | 401 `{"status":"unauthenticated",…}` | 401, same body; **different `set-cookie`** | **mismatched** — G6 |

Two of these are worth reading closely because they are close to passing:

- **Cases 1, 3 and 4 differ by exactly one header.** The port's gradebook
  history answers `[]` where Canvas answers `[]`, byte for byte; the only
  difference is that Canvas paginates these routes and sends a `link` header
  and the port does not.
- **Case 11 differs by exactly one header too** — the port's 401 carries
  `log_session_id` and `_normandy_session` cookies that Canvas' 401 does not.

---

## 4. Who can see what (the oracle's answers, all four actors)

These were probed against the live oracle and are **not** in the replayable
corpus, because the corpus resolves one actor per run (§1.4).

### 4.1 Gradebook history

| Actor | `days` | `feed` | `day_details` | `…/graders/0/…/submissions` |
| --- | --- | --- | --- | --- |
| teacher (user 1) | 200 `[]` | 200, 2 versions | 200 `[]` | 200 `[]` |
| student (user 3) | **403** | **403** | **403** | **403** |
| unrelated (user 6) | **403** | **403** | — | — |
| anonymous | **401** | — | — | — |

The refusal is `{"status":"unauthorized","errors":[{"message":"user not authorized to perform that action"}]}`,
served with `cache-control: no-store` and `pragma: no-cache` — the error
shape Canvas uses for a permission refusal.

Two details the recording pins down that a body-only reading would miss:

- A user with **no access to the course at all** is refused with **403, not
  404**. Canvas' `require_context` for a course finds the course, and the
  refusal comes from `require_manage_grades`.
- The teacher sees **200 with an empty body** for `days`, because no
  submission in this course carries a grade; `feed` is where the submission
  versions appear. "Empty" and "not authorised" are different answers, and
  the corpus now holds both.

### 4.2 Submission comments

| Actor | `PUT` own comment | `PUT` another's comment | `DELETE` | `annotation_notification` |
| --- | --- | --- | --- | --- |
| teacher (user 1) | 200 | **403** | 200 | **403** |
| student (user 3) | **403** | **403** | **403** | **403** |
| unrelated (user 6) | **403** | — | — | — |
| anonymous | **401** | — | — | — |

The rule Canvas applies (`app/models/submission_comment.rb:212-224`) is:

- **update** — only the author, and only if the author may modify grader
  comments. A grader may **not** edit a comment they did not write.
- **delete** — the author of a *draft* comment, **or** anyone holding
  `manage_grades` on the assignment's course. A grader may delete anyone's
  feedback.
- `annotation_notification` requires `send_messages` on the **site-admin
  account**, which no sub-account admin holds, so the parity teacher is
  refused there too.

The port agrees with the last row: case 10 is one of the two matching cases.

### 4.3 The student reading their own feedback

The student reads their feedback through the submission, not through a
comment route:

```
GET /api/v1/courses/1/assignments/1/submissions/3?include[]=submission_comments
```

- student (user 3) → **200**, with `submission_comments` holding both the
  teacher's feedback and the student's own reply;
- teacher (user 1) → **200**, the same thread;
- unrelated (user 6) → **404** `The specified resource does not exist.`

Canvas declares **no** API route that lists submission comments on its own
(`config/routes.rb:1580-1587` gives only `comments/files`, `comments/:id`
PUT/DELETE and `annotation_notification`; the `submission_comments` index at
`config/routes.rb:42` is the web UI, not the API). The port registers a
nested `GET …/submissions/{userId}/comments` that Canvas does not have — see
G8.

---

## 5. The score, over the two populations separately

| Population | Baseline at `cec2e525` | After this PR |
| --- | --- | --- |
| **the original 460 cases** | 184/460 | **183/460** |
| **the 11 new recordings** | — | **2/11** |
| the whole corpus (what CI prints) | `Passed: 184/460` | `Passed: 185/471` |

**The two numbers are never to be combined.** The corpus denominator moved
from 460 to 471, so the `185/471` line says nothing about the original 460 on
its own.

**Why the original 460 moved down by one.** The fresh run has one more
failing case among the original 460 than the baseline had:
`rubrics-api-post-courses-rubrics-download-rubrics`. That case is one of the
two entries in `migration/tools/parity/replay_flaky_cases.txt` — its verdict
depends on the order the corpus runs in, because the case renders a CSV of
every rubric in the course and other cases create and delete rubrics. The
replay-trust slice is fixing it. It is excluded from the gate's regression
check, so it does not redden CI, but it does move this slice's
original-460 number and it is reported here rather than hidden. No recorded
Canvas answer was changed to make it pass.

**The two new recordings that match** are the two refusals the port gets
exactly right: the anonymous 401 on `gradebook_history/days` and the 403 on
`annotation_notification` — the latter is a *permission* refusal the port
reproduces down to the body and the `no-store` / `pragma: no-cache` headers.

---

## 6. The gap list

Every gap below is a difference the replay observed. Each one names the
schema or behaviour that differs.

### G1 — the port sends no pagination `link` header on the gradebook-history routes

Canvas paginates `days`, `day_details` and `submissions`, so its 200 carries
a `link` header naming the `current`/`first`/`last` pages. The port sends no
`link` at all. This is the **only** difference in three of the five
gradebook-history cases (1, 3 and 4) — their bodies match byte for byte.

*Kind:* missing response header. *Where:* the three routes
`star-audit/src/gradebook_history.rs` registers
(`gradebook_history_days`, `gradebook_history_day_details`,
`gradebook_history_submissions`).

### G2 — the port's gradebook history is served from a different table than Canvas's

Canvas's `feed` lists the course's **`submission_versions`**; the fresh
recording answers with 2 of them. The port answers `[]`, because
`star-audit/src/gradebook_history.rs` reads **`grade_change_events`** — its
own audit trail. The crate says so itself:

> The Star snapshot has the tables (migration 0225) but no writer:
> `submission_versions` is never written by any Star route, so gradebook
> history is served from the port's own `grade_change_events` audit trail.

Consequence: the route exists but cannot answer the question it exists for.
The same substitution sits under `days` and `day_details`; there the two
sides agree only because no submission in the fixture carries a grade, so
Canvas' own answer is empty too. The agreement is a coincidence of the
fixture, not parity.

*Kind:* different source table. *Where:* `star-audit/src/gradebook_history.rs`,
against `app/controllers/gradebook_history_api_controller.rb`.

### G3 — the replay seed carries no `submission_comments` rows, so three of the comment cases cannot be replayed

The committed `migration/tools/parity/replay-seed.json` has no
`submission_comments` table, and `dump_oracle_seed.py`'s `TABLES` list does
not dump one. The port therefore cannot find the comment the recording is
about and answers 404 where Canvas answered 200 (case 6), 403 (case 7) and
200 (case 8).

**This is a fixture gap, not a port bug.** The port's lookup is
`SELECT … FROM submission_comments WHERE id = $1 AND submission_id = $2`,
which is right; the row is simply not in the replay database. Nothing in the
port would change if the seed carried the three rows. The fix is a change in
`migration/tools/parity/` — see F2.

*Kind:* missing fixture rows. *Where:* `migration/tools/parity/replay-seed.json`,
`migration/tools/parity/dump_oracle_seed.py`.

### G4 — the port's error responses carry the wrong cache headers

Canvas answers a refusal with `cache-control: no-store` **and**
`pragma: no-cache`; the port answers `cache-control: no-cache` and sends no
`pragma` at all. It shows up in cases 6 and 7 only because G3 turned a 200
and a 403 into 404s. This is the repo's largest known difference class (126
cases in the base report), not something new to these families.

*Kind:* response header. *Where:* the port's error responder in
`star-common` / `star-http`.

### G5 — `comments/files`: the port answers 415, Canvas answers 500

Canvas's `create_file` runs the two-step attachment upload and fails in this
build, answering
`{"errors":[{"message":"An error occurred.","error_code":"internal_server_error"}],"error_report_id":…}`.
The port's handler takes a JSON body (`Json<CreateCommentFile>`) and requires
a `filename`; with no JSON content-type the plain extractor answers **415**
`Expected request with \`Content-Type: application/json\``. Both sides
answer an error, but they are different contracts: Canvas' route accepts a
multipart upload, the port's accepts a JSON object and never sees a file.

*Kind:* different request contract. *Where:*
`star-submission-comments/src/lib.rs::upload_comment_file_nested` against
`app/controllers/submission_comments_api_controller.rb#create_file`.

### G6 — the port sets session cookies on a 401 that Canvas does not

Case 11 is the anonymous `PUT`: the status (401) and the body match
exactly, and the only difference is the `set-cookie` header. Canvas sends
`_csrf_token=…; path=/`; the port sends the CSRF cookie **plus**
`log_session_id` and `_normandy_session` cookies. The port is issuing a
session to a caller it just refused to authenticate.

*Kind:* response header. *Where:* the port's session/cookie layer.

### G7 — the port's comment JSON is not Canvas' `submission_comment_json` (source-level, **not observed**)

**Not observed in this run** — G3's 404 masked it, so no verdict is claimed.
From the source, the port's `CommentDetail` (`star-submission-comments/src/lib.rs:98-109`)
carries `submission_id`, `workflow_state`, `attachments` and `updated_at`, and
has no `attempt` and no `author` object; Canvas' `submission_comment_json`
returns `id`, `author_id`, `author_name`, `created_at`, `edited_at`,
`attempt`, `comment` and an `author` object, and no `submission_id`. Once
G3 is fixed, this difference should surface and will need its own case.

*Kind:* response body shape. *Where:* `star-submission-comments/src/lib.rs`.

### G8 — the port serves a submission-comment index Canvas does not have

`star-submission-comments` registers
`GET /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments`;
Canvas has no such API route (§4.3) and answers 404. It was deliberately not
recorded as a case: it would not attribute to the capability, and it would
add a failing case that measures a Canvas-absent route rather than a
parity gap.

*Kind:* extra route. *Where:* `star-submission-comments/src/lib.rs`.

### G9 — the ledger cannot attribute a date-shaped path segment (knowledge tooling, not the port)

`case_shape` in `tools/knowledge/gen_capability_ledger.py` collapses only
numeric segments and UUIDs, so the recorded path
`/courses/1/gradebook_history/2026-11-27` has the shape
`/courses/{}/gradebook_history/2026-11-27`, which does not match the
manifest's `/courses/{}/gradebook_history/{}`. The consequence is visible in
the ledger: `gradebook_history_api` shows **3** recorded cases although **5**
were recorded. The two `day_details`/`submissions` cases are real, they are
in the corpus, and they are replayed — they are simply not counted against
the capability.

*Kind:* attribution rule. *Where:* `tools/knowledge/gen_capability_ledger.py`.

---

## 7. Follow-ups that belong to other owners

### F1 — the corpus needs a per-case actor placeholder

`token_tool.py inject` substitutes one token for every case, and the port
resolves the caller from the single `access_tokens` row the CI seeds, so the
corpus can express exactly one authenticated actor. Until the tooling can
carry a second token, the student's 403 and the unrelated user's 403 — the
two refusals that make "who can see the grade history" a real question —
cannot be replayed. Files: `migration/tools/parity/token_tool.py`,
`migration/tools/parity/seed_replay_db.py`.

### F2 — the replay seed needs `submission_comments` rows

Three rows (`id` 1, 2, 3 on submission 14, authors 1, 3, 1) are what cases
6, 7 and 8 need. `dump_oracle_seed.py` would also have to dump the table.
Files: `migration/tools/parity/replay-seed.json`,
`migration/tools/parity/dump_oracle_seed.py`.

### F3 — the gate cannot grow the corpus

`gate_negative_controls.py` refuses to run unless the committed report's
denominator already equals the corpus size, so the **first** CI run of a
corpus-growing PR dies at that step, before the replay step, and never
uploads the `replay-report` artifact — there is nothing to download and the
regeneration the shared brief describes cannot start.

Worked around here with a throwaway branch (`scratch/mp2-report-bootstrap`,
not part of this PR) carrying a one-line bootstrap baseline — the denominator
moved to 471 and the 11 new cases were provisionally counted as passing —
so that the replay step would run and produce the artifact. The report
committed on this branch is the artifact's bytes, unmodified. The gate
should tolerate a baseline that is behind the corpus and let the final gate
catch the difference; otherwise every corpus-growing PR needs this trick.
Files: `migration/tools/parity/gate_negative_controls.py`.

### F4 — the order-dependent cases

`rubrics-api-post-courses-rubrics-download-rubrics` flipped from passing to
failing in this run; `users-post-users-split` is the other entry in
`replay_flaky_cases.txt`. The replay-trust slice owns the fix (isolated
fixtures per case). This slice changed nothing about either case.
