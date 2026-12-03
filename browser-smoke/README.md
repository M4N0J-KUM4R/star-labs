# Browser smoke tests

Playwright end-to-end smoke tests for the server-rendered `star-ui` shell,
defined by `specs/p5-ui-shell.md` §4 (journeys) and §6 (CI plan). The suite
runs in GitHub Actions (`.github/workflows/browser-smoke.yml`) against a real
`star-http` debug binary and a real PostgreSQL 16 service container — no
mocks, no route interception.

The matched journey ([below](#the-matched-journey)) additionally runs the
same binary in the **pilot posture**, so every answer carries the
`x-star-edge-backend` header and the suite can say which backend answered.
That posture needs a Rails origin to forward to, so the workflow starts a
small stub for it. The stub is **not** a mock of the journey: it is the thing
the journey must never reach, and it records every request it answered so the
journey can prove it never fell back.

## Coverage

| Journey | Spec file | What it proves |
| --- | --- | --- |
| Login → dashboard | `tests/login-dashboard.spec.ts` | Logged-out `/` and `/dashboard` redirect to `/login?next=…`; the seeded teacher logs in through the real CSRF-protected form; the dashboard renders at least one `.ic-DashboardCard` with `data-course-id` linking `/courses/{id}` via `a.ic-DashboardCard__link`; `window.ENV.current_user_id` is set. |
| Dashboard → course home | `tests/dashboard-course-home.spec.ts` | Clicking a card lands on `/courses/{id}`; `ul#section-tabs` renders the 13 tabs in the fixed `DEFAULT_COURSE_TABS` order (Settings last for a teacher); the front-page body renders in `#wiki_page_show .user_content`; `ENV.context_asset_string === "course_{id}"` and `ENV.active_context_tab === "home"`; a course with no front page renders `#context_modules .context_module`. |
| Access control + logout | `tests/access-control-logout.spec.ts` | Logged-out `/dashboard` redirects to login; an unenrolled non-admin gets the error page (403/404) on `/courses/{id}` with no course-name leak; teacher logout via `form[action="/logout"]` (hidden `_csrf`, double-submit) redirects to `/login` and the stale session no longer authorizes `/dashboard`. |
| Teacher creates → student uploads and submits → teacher grades → student reloads | `tests/assignment-submission-grading-journey.spec.ts` | The matched teacher/student journey of `docs/migration-completion-handoff.md` §5 ("Browser parity"), with backend attribution, wrong-role denial, cross-tenant denial and database read-back on every step. See [The matched journey](#the-matched-journey) below. |

## The matched journey

`tests/assignment-submission-grading-journey.spec.ts` is the first matched
teacher/student journey the handoff asks for (§5, "Browser parity"):

> teacher creates assignment → student uploads and submits → teacher posts
> grade → student reloads and sees it

It runs against the **real** `star-http` binary and the **real** PostgreSQL
service, through the real UI and the real API. There are no mocks and no
route interception anywhere in it.

### The steps and what each one asserts

| # | Step | Actor | Backend attribution | Authorization | Stored result |
| --- | --- | --- | --- | --- | --- |
| 1 | The teacher creates an assignment through the real form (`#assignment_edit_form`) | teacher | every response of the step carries `x-star-edge-backend: rust` | the teacher is the actor who may create an assignment | the `assignments` row holds the title, `points_possible`, `workflow_state = published` and the group the page rendered |
| 2 | The student opens the assignment, uploads the file through the page's own multipart form (`#submission_file`), and the page flips to "Submitted" | student | the upload answer and the reload carry `rust` | the student gets `#submit_assignment` and **not** the teacher's `#submissions_table` | `submission_files` holds the filename, content type and size, plus the storage key, the digest of the bytes and `file_state = available`; `submissions.submission_type = online_upload` and `workflow_state = submitted` |
| 3 | The teacher posts the grade in the SpeedGrader | teacher | the grade answer and the reload carry `rust` | the student is in the grading queue with a submitted pill | `submissions.score`, `workflow_state = graded` and `grader_id` = the teacher |
| 4 | The student reloads `/grades` and sees the grade | student | the page carries `rust` | no teacher chrome: `#view_gradebook_link` is absent | the `score` the page rendered is the `score` in the database |
| 5 | The student reaches for the teacher's grading controls | student | every answer carries `rust` | SpeedGrader, gradebook grid and gradebook CSV each answer **403** with the error page and none of the controls; no course name and no comment leak | — |
| 6 | A user from another tenant looks at the course | outsider (tenant B) | every answer carries `rust` | the course, the assignments index and the submission API each answer **403**; no course name, assignment title, score, attachment or comment leaks | — |
| 7 | Backend attribution itself | student | `/health` carries `rust`; a path deliberately **not** on the allowlist is decided for Canvas, comes back stamped `canvas`, and reaches the fallback exactly once | — | the fallback's hit log holds **no** entry for any journey path |
| 8 | The upload control and the attachment are on every page of the journey | student + teacher | — | — | the assignment page offers a file picker and a multipart form; the student's page, the teacher's page and the SpeedGrader all render the uploaded file; `submission_files` names the bytes |

Step 7 is the control that makes the attribution meaningful: without it,
"everything says `rust`" could be a constant header. The control proves the
header discriminates, and the fallback's hit log proves the journey's own
requests never reached the fallback.

### The pilot posture (where the attribution comes from)

The attribution header exists only in a **pilot posture**: the edge stamps
`x-star-edge-backend: rust|canvas` on every answer when it is installed
(`migration/crates/star-proxy/src/edge.rs`, `docs/production-cutover.md`). In
the historical `rust-first` posture no edge is installed and no header is
stamped, so a suite that boots the binary plainly cannot say which backend
answered.

So the workflow starts the **same binary a second time**, on `STAR_PORT
18090`, in the `rails-default` posture:

```sh
STAR_EDGE_MODE=rails-default
STAR_CANVAS_ORIGIN=http://127.0.0.1:18091   # the stub fallback
STAR_EDGE_RUST_ROUTES="GET /dashboard, GET /login, …"
```

`STAR_EDGE_RUST_ROUTES` is the allowlist of the pairs the port answers.
Everything else is decided for Canvas and forwarded to the fallback.

The posture also **gates the port's copy on its freshness**
(`docs/edge-freshness.md`): the port may answer from its own copy only while
that copy is vouched for, and the voucher is one row per scope in the port's
own database — the generation row the refresh writes when it commits the
covered rows. A scope with no row, a row whose state is not `ok`, or a row
older than the bound is **not** vouched for, and then the edge decides
*every* enabled pair for Rails: the posture that answers the whole journey
from the fallback. So an instance that is meant to answer from the port needs
that row, and the bound it is judged by:

```sh
STAR_EDGE_FRESHNESS_SCOPE=default
STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS=3600
psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -c \
  "INSERT INTO sync_generations (scope, generation, applied_at, state, source_id)
   VALUES ('default', 1, now(), 'ok', 'browser_smoke')
   ON CONFLICT (scope) DO UPDATE
     SET generation = sync_generations.generation + 1,
         applied_at = now(), state = 'ok', source_id = EXCLUDED.source_id"
```

This is the same row the repo's own edge check writes
(`migration/tools/parity/rails_default_edge_check.py`), and the workflow
checks that an enabled path is answered by the port before the journey
starts, so a copy that is not vouched for fails as a plain message instead of
a confusing assertion. The bound is an hour because nothing refreshes the
copy in this job — the fixture wrote the rows, so the copy is as fresh as it
can be — and a bound shorter than the run would lapse it mid-journey.

### The stub fallback (`edge/stub_canvas.py`)

The Rails instance the edge forwards to is a ~150-line stdlib Python server.
It exists for exactly one reason: **to be the thing the journey must not
reach.** It answers every request with an `X-Upstream-Marker` header and
records each request it answered in `edge/hits.jsonl` (method and path only —
no headers, no cookies, no body).

It is not a mock of the journey. The journey drives the real binary against
the real database; the stub only answers what the edge forwards to it, and
the journey asserts the fallback was consulted for nothing the port owns.
This is the same
instrument the repo's own edge checks use (`migration/tools/parity/
star_edge_check.py`: "The upstream is distinguishable: it answers with an
`X-Upstream-Marker` header").

The allowlist is worth keeping honest: while it was being written, the stub
caught two real misroutes — `GET /courses/{id}/gradebook.csv` and
`GET /api/v1/courses/{courseId}/assignments/{assignmentId}` were silently
answered by the fallback instead of the port. Both are on the allowlist now,
and step 7 fails if any journey path reaches the fallback again.

The first CI run caught six more, and they are the same class: the shell's
own page dependencies. `GET /api/v1/auth/me`,
`GET /api/v1/users/self/todo`, `GET /api/v1/dashboard/dashboard_cards` and
`GET /api/v1/conversations/unread_count` are the probes the dashboard bundle
fires, and `/fonts/**` and `/images/**` are the Canvas assets the port
vendors and embeds. The port answers every one of them in the historical
posture, so the pilot allowlist names them too — a path the port owns must
not change behaviour between postures, and leaving one off the list makes the
journey's pages run on Rails answers (in CI: on the stub).

Step 7 reads the hit log against the SAME `STAR_EDGE_RUST_ROUTES` string the
edge reads, so the rule is the pilot's own statement of ownership and the
two cannot drift apart:

- the fallback was consulted for **no request the port owns** (the port's own
  paths, and the shell's traffic the pilot leaves to Rails are both fine);
- the fallback was consulted for **no journey path** at all; and
- the deliberate control path reached the fallback **exactly once**, stamped
  `canvas`, so the attribution header is discriminating rather than constant.

That last rule is the one that was wrong the first time round: it demanded
that the fallback stay *silent* apart from the control, which no pilot
posture can promise — the posture forwards every path the allowlist does not
name. The rule is about journey paths and about what the port owns, not
about the fallback answering nothing at all.

### Honest verdicts: a blocked step was a failure

Step 8 used to **fail on the first CI run**, and that was the point. It
recorded the gaps the port did not close yet, and it failed rather than
skipping, so CI could not present the gap as a pass:

1. the assignment page had no file-upload control (no `input[type="file"]`,
   no multipart form) — the upload could only be driven through the API;
2. the uploaded attachment was not rendered on the student's assignment page;
3. nor on the teacher's assignment page;
4. nor in the SpeedGrader;
5. the attachment was metadata only — `submission_files` had no storage key
   and no byte column, so the bytes were never received and could not be
   downloaded back.

The port now does all five, so the same checks are **assertions**: the page
offers the file picker and the multipart form, the student's page, the
teacher's page and the SpeedGrader all render the uploaded file, and the row
names the bytes (a storage key, the digest of what arrived, the state of the
bytes) so they can be read back — the teacher downloads exactly the bytes the
student uploaded, and an unrelated user is refused the file.

The spec still writes `test-results/journey-verdicts.json` — the per-step
verdict list, `PASS` or `BLOCKED`, written without a timestamp so two runs can
be compared.

Step 8 is the **last** test in the file on purpose: a failure in a serial
group skips the rest of the group, so nothing that can be proven is hidden
behind a known gap.

### What this journey does NOT prove

- **It is not a Rails-vs-Rust comparison.** There is no Canvas instance in
  CI, so the suite proves the port's own behaviour, not that it matches
  Rails' answers for the same input. The comparison against the pinned Rails
  oracle stays with the corpus replay.
- **It does not prove the upload is at parity with Canvas.** The port
  receives the bytes the browser sent, stores them, shows the attachment on
  the pages of the journey and serves the same bytes back to a grader — but
  there is no Canvas instance in CI to compare those answers with, so the
  comparison stays with the corpus replay.
- **It does not cover the accessibility and localization families**
  (keyboard navigation, labels/focus, localization, high-contrast
  rendering), the session-expiry family beyond the logout the existing
  `access-control-logout.spec.ts` covers, or the remaining feature families
  (admin SIS/report workflows, modules/content, communications, Canvas
  integrations). Those are the next slices.
- **The allowlist is the journey's, not the deployment's.** A pair that is
  not on it is decided for Canvas in the pilot posture; that is the edge's
  contract, not a claim about what the port could serve.

## Local run

```bash
# 1. PostgreSQL with an empty database (migrations run at server boot).
createdb star_lms_smoke

# 2. Build + start the real binary (STAR_PORT default 8080; 18089 matches CI).
cd migration
DATABASE_URL=postgres://localhost/star_lms_smoke \
STAR_JWT_SECRET=dev-secret STAR_PORT=18089 \
  ./target/debug/star-http        # or: cargo run --locked -p star-http

# 3. Seed the fixture (idempotent — safe to re-run).
psql "postgres://localhost/star_lms_smoke" \
  -v ON_ERROR_STOP=1 -f browser-smoke/fixtures/seed.sql

# 4. Install + run the suite (config defaults to http://localhost:18089).
cd ../browser-smoke
npm ci
npx playwright install --with-deps chromium
npx playwright test                       # or: STAR_BASE_URL=http://localhost:18089
```

### Running the matched journey locally

The matched journey needs the **pilot posture** (it refuses to run without
it), so it needs a second instance of the binary and the stub fallback:

```bash
# 5. The stub Rails origin the pilot edge forwards to. It records every
#    request it answers in edge/hits.jsonl.
python3 browser-smoke/edge/stub_canvas.py \
  --port 18091 --hits browser-smoke/edge/hits.jsonl &

# 6. The same binary again, in the pilot posture, on 18090. The allowlist is
#    the set of pairs the port answers; everything else goes to the stub. The
#    freshness scope and bound are the ones the CI job uses: the port may
#    answer from its own copy only while that copy is vouched for.
cd migration
STAR_EDGE_MODE=rails-default \
STAR_CANVAS_ORIGIN=http://127.0.0.1:18091 \
STAR_EDGE_RUST_ROUTES="GET /dashboard, GET /login, POST /login/canvas, …" \
STAR_EDGE_FRESHNESS_SCOPE=default \
STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS=3600 \
DATABASE_URL=postgres://localhost/star_lms_smoke \
STAR_JWT_SECRET=dev-secret STAR_PORT=18090 \
  ./target/debug/star-http &

# 7. Vouch for the port's copy. Without this row the edge decides EVERY
#    enabled pair for Rails, and the journey runs on the stub's answers — the
#    same row the CI job writes (see "The pilot posture" above).
psql "postgres://localhost/star_lms_smoke" -v ON_ERROR_STOP=1 -c \
  "INSERT INTO sync_generations (scope, generation, applied_at, state, source_id)
   VALUES ('default', 1, now(), 'ok', 'browser_smoke')
   ON CONFLICT (scope) DO UPDATE
     SET generation = sync_generations.generation + 1,
         applied_at = now(), state = 'ok', source_id = EXCLUDED.source_id"

# 8. Run the journey against it. The spec reads the SAME allowlist the edge
#    reads (STAR_EDGE_RUST_ROUTES) to decide what the port owns, so it has to
#    be in the test process's environment too — the workflow inherits it from
#    the job env.
cd ../browser-smoke
STAR_PILOT_BASE_URL=http://localhost:18090 \
STAR_STUB_HITS="$PWD/edge/hits.jsonl" \
STAR_EDGE_RUST_ROUTES="GET /dashboard, GET /login, POST /login/canvas, …" \
  npx playwright test tests/assignment-submission-grading-journey.spec.ts
```

The allowlist is the one in `.github/workflows/browser-smoke.yml`
(`STAR_EDGE_RUST_ROUTES`); copy it from there rather than retyping it. A
path that is missing from it is decided for Canvas and silently answered by
the stub — which is exactly what the journey's step 7 fails on.

## Seeding strategy

- **Why SQL and not the API:** `POST /api/v1/auth/register` only allows
  `role=student`, and the journeys need a teacher with enrollments. The
  fixture therefore inserts users, courses, enrollments, a front page and a
  module directly, with the exact column lists used by
  `migration/crates/star-ui/tests/ui_integration.rs`.
- **Password hash:** an argon2id PHC string for `SmokeTest-123!` with the
  Rust `argon2` crate defaults (`v=19, m=19456, t=2, p=1`) — identical to
  what `star-auth::hash_password` produces, so it verifies through the
  normal login path. No plaintext password is ever stored.
- **Sentinel ids + `setval`:** fixture rows use explicit `9900xx` ids and
  every touched sequence (`users_id_seq`, `courses_id_seq`,
  `enrollments_id_seq`, `pages_id_seq`, `modules_id_seq`) is re-based with
  `setval(..., GREATEST(MAX(id), sentinel))`, so later inserts never
  collide. The fixture deletes its sentinel rows first, making it
  idempotent for local re-runs.
- **Ordering:** the seed runs *after* the server boots — `star-http` runs
  `star_db::MIGRATOR` at startup (see `migration/crates/star-http/src/main.rs`),
  so the schema exists by the time `psql -f seed.sql` executes.
- **Journey fragments:** each journey owns a `seed-<topic>.sql` fragment with
  its own sentinel range (`9900xx` … `9970xx`), applied in glob order, and
  each fragment is self-sufficient: it does not depend on `seed.sql`'s rows.
  `seed-journey.sql` owns two accounts (the two tenants), three users, one
  course, two enrollments and one assignment group. Its delete order is
  load-bearing: `assignment_groups.course_id` and
  `submission_comments.submission_id` do **not** cascade, so the group goes
  before its course and the journey's own comments and attachments are
  removed by course scope before the course.

## Maintenance notes

- **Tab order** in `tests/dashboard-course-home.spec.ts` mirrors
  `DEFAULT_COURSE_TABS` in `migration/crates/star-courses/src/lib.rs`
  (plus the teacher-only Settings tab). If the tabs API changes, update
  `EXPECTED_TAB_LABELS` to match.
- **Sentinel ids** live in two places: `fixtures/seed.sql` and
  `tests/helpers.ts`. Keep them in sync. The journey fragments keep their own
  ids in their own spec file (`tests/assignment-submission-grading-journey.spec.ts`
  ↔ `fixtures/seed-journey.sql`), the way `grading-journey.spec.ts` and
  `assignments-journey.spec.ts` do.
- **Port:** the workflow uses `STAR_PORT=18089`; `playwright.config.ts`
  defaults to `http://localhost:18089` and can be overridden with
  `STAR_BASE_URL`. The matched journey uses its own instance on 18090 and
  `STAR_PILOT_BASE_URL`.
- **Selectors** follow the Canvas-style contracts rendered by the askama
  templates (`#login_form`, `.ic-DashboardCard`, `#section-tabs`,
  `#wiki_page_show`, `#context_modules`, `form[action="/logout"]`); prefer
  `getByRole`/`getByLabel` where the template gives accessible names.
- **Failures** upload `migration/server.log`, `migration/pilot-server.log`,
  `browser-smoke/edge/stub.log`, `browser-smoke/edge/hits.jsonl`,
  `test-results/` and `playwright-report/` as CI artifacts
  (`browser-smoke-failure`).
