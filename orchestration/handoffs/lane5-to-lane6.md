# Handoff: Lane 5 (GraphQL + UI) → Lane 6 (coordinator)

**From:** Lane 5 — `sprint/p6-graphql-ui`
**Date:** 2026-12-19
**Why Lane 6:** one item is a `.github/workflows/**` change (Lane 6 owns the
workflows), and one item is in `star-modules`, which no lane owns but which
the ledger's family list names as the owner of `FAMILY-context_modules_api`.

Neither item is a behaviour change to a crate Lane 5 owns, so neither is in
Lane 5's PR.

---

## 1. The pilot edge's route allowlist has no module API path

**File:** `.github/workflows/browser-smoke.yml`, the `STAR_EDGE_RUST_ROUTES`
environment variable (the allowlist the pilot edge routes to the port).

**The gap.** The module journey Lane 5 added
(`browser-smoke/tests/modules-content-journey.spec.ts`) drives the course
home page through the pilot instance and asserts
`x-star-edge-backend: rust` on it — that part works, because
`GET /courses/{id}` IS on the allowlist.

The module API is not on the allowlist. The pilot edge therefore answers
`GET /api/v1/courses/{courseId}/modules` and
`POST /api/v1/courses/{courseId}/modules` from the Canvas fallback instead
of from the port, so the journey cannot assert attribution on those two
requests and has to call the port directly.

**The patch.** Add these two routes to the allowlist:

```diff
         GET /courses/{id}, GET /courses/{id}/assignments,
         POST /courses/{id}/assignments, GET /courses/{id}/assignments/new,
         GET /courses/{id}/assignments/{aid},
+        GET /api/v1/courses/{courseId}/modules,
+        POST /api/v1/courses/{courseId}/modules,
         POST /courses/{id}/assignments/{aid}/submissions,
```

**Why it is safe.** Both routes are already answered by the port
(`migration/crates/star-modules/src/lib.rs:1282-1283`), both are already
covered by the port's own tests, and the journey already asserts the port's
behaviour on them against the port directly. Putting them on the allowlist
only changes WHICH server answers in the pilot posture — from the Canvas
fallback to the port — which is the point of the allowlist.

**What it buys.** The module journey's write can then carry the attribution
header, so every answer the journey records says which backend produced it.

---

## 2. The module API's request body is flat on the port and nested on Canvas

**File:** `migration/crates/star-modules/src/lib.rs`
**Function:** `create_module` (line 386), and the `CreateModule` struct
(line 82).

**Canvas' behaviour:**
`app/controllers/context_modules_api_controller.rb:357-362` —


```ruby
def create
  if authorized_action(@context.context_modules.temp_record, @current_user, :create)
    return render json: { message: "missing module parameter" }, status: :bad_request unless params[:module]
    return render json: { message: "missing module name" }, status: :bad_request unless params[:module][:name].present?

    module_parameters = params.require(:module).permit(:name, :unlock_at, :require_sequential_progress, :publish_final_grade)
    ...
    @module.workflow_state = "unpublished"
```

So Canvas takes the NESTED body `{"module": {"name": "…"}}`, answers
`400 "missing module parameter"` without it, and creates the module
**unpublished**.

**The port:** `CreateModule { name: String, position: Option<i32> }` is
deserialized flat, and `create_module` inserts
`workflow_state = 'active'`.

**The patch** (for whoever owns `star-modules`):

```rust
// Canvas takes the nested body: params.require(:module)
// (app/controllers/context_modules_api_controller.rb:362).
#[derive(Debug, Deserialize)]
pub struct CreateModule {
    #[serde(default)]
    pub module: Option<CreateModuleParams>,
}
```

and the handler reads `body.module` — answering
`400 "missing module parameter"` when it is absent — and inserts
`workflow_state = 'unpublished'` the way Canvas does.

**The scope.** The port's `unlock_at`, `require_sequential_progress`,
`publish_final_grade` and `requirement_count` are not in the input either;
Canvas permits them at the same line. Whether the port's `modules` table
carries those columns is a schema question for the same owner.

**How Lane 5 left it.** The browser journey drives the port's own flat shape
and says so in the spec's header comment. Lane 5 does not assert the port's
shape as if it were Canvas' — it records the deviation.

---

## 3. The course home shows an unpublished module to a student

**File:** `migration/crates/star-modules/src/lib.rs`
**Function:** `load_modules` (line 361), used by
`migration/crates/star-ui/src/handlers/course.rs:135-137`.

**Canvas' behaviour:**
`app/views/context_modules/_content_next.html.erb:184` selects only the
published modules for a student —

```erb
<% @modules.select(&:published?).each do |m| %>
```

— while line 211 (the teacher's branch) shows every module.

**The port:** `load_modules` is

```sql
WHERE course_id = $1 AND workflow_state <> 'deleted'
```

so an unpublished module is listed to a student too.

**The patch** (for whoever owns `star-modules` and the course-home handler):
give `load_modules` the viewer's role and select `workflow_state = 'active'`
for a student. The API list (`GET /api/v1/courses/{courseId}/modules`) has
the same question and the same answer: Canvas' `context_modules_api_controller`
lists only the modules the caller may see.

**How Lane 5 left it.** `browser-smoke/tests/modules-content-journey.spec.ts`
carries the Canvas rule as a `test.fixme`, so the gap is visible in the
Playwright report rather than asserted away, and the running assertions
cover what the port does meet.

---

## 4. Two GraphQL types the port declares with the wrong SHAPE

These are in `star-graphql`, which Lane 5 owns, so they are **not** a
handoff — they are recorded in Lane 5's manifest as FAIL entries with the
same citations, and they are listed here so the coordinator can see they are
known and not forgotten.

- `AssignmentGroupRules.neverDrop` is `ID` on the port; Canvas declares it
  `[Assignment!]` (`canvas-src/schema.graphql:1376`). The pinned frontend
  selects `neverDrop { _id }` (`Gradebook__GetAssignmentGroups`), so the
  document is invalid against the port and valid against Canvas.
- `Enrollment.role` is `String` on the port; Canvas declares it the
  `EnrollmentRole` object (`app/graphql/types/enrollment_type.rb:153`,
  `canvas-src/schema.graphql:4804`). The pinned frontend selects
  `role { _id name }` (`Gradebook__GetEnrollments`).

Both are in the manifest as FAIL with the measured gap. Closing them needs a
decision about where the port gets a role's `_id` and name (Canvas reads its
`Role` records) and where it gets the assignment group's never-drop
assignments — neither is a mechanical field addition, which is why Lane 5
recorded the gap rather than guessing the data.
