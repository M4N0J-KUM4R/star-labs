# Lane 4 → Lane 3: the grading jobs' enqueue contract

**From:** lane 4 (wave 2) — `sprint/p6-jobs-sis`, the **queued job** path
(`star-worker`, `star-jobs`).
**To:** lane 3 — the **request** path for grading (`star-gradebook`,
`star-assignments`, `star-submission-comments`).

Lane 4 has implemented the **worker** side of the three grading jobs. The
request path that *queues* them is lane 3's. This note is the contract between
the two: the enqueue functions lane 3 must call, and where Canvas does the
same thing.

Nothing in lane 3 has to change for lane 4's handlers to exist; the note is
what makes the workflow *closed* — a request that queues a job whose handler
runs and produces the effect.

---

## 1. `AbstractAssignment#post_submissions` — the grade posting

**Canvas** (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:71-80`):

```ruby
progress.process_job(
  assignment,
  :post_submissions,
  { preserve_method_args: true, priority: Delayed::HIGH_PRIORITY },
  progress:,
  submission_ids:,
  posting_params:,
  skip_content_participation_refresh: false
)
```

**The effect** the job produces (`canvas-src/app/models/abstract_assignment.rb:4386`):
`submissions.update_all(posted_at: update_time, updated_at: update_time)`.

**Lane 4 calls this** (`migration/crates/star-jobs/src/grading.rs`):

```rust
pub async fn enqueue_post_submissions(
    db: &PgPool,
    user_id: Option<i64>,
    assignment_id: i64,
    submission_ids: Option<&[i64]>,
) -> Result<Job, ApiError>
```

**The patch** — in the request path, where the submission ids are already
computed (after the enrolment visibility rules,
`canvas-src/app/graphql/mutations/post_assignment_grades.rb:60-64`):

```rust
// where the mutation already has `submission_ids` and `assignment`
let job = star_jobs::enqueue_post_submissions(
    &state.db,
    Some(current_user.id),
    assignment.id,
    Some(&submission_ids),
).await?;
```

**The `submission_ids` are the whole point.** Canvas posts the submissions the
request selected, not every submission of the assignment
(`canvas-src/app/models/abstract_assignment.rb:4368-4373`). The port's handler
honours the payload: `None` means every active submission of the assignment.

---

## 2. `AbstractAssignment#hide_submissions` — the grade hiding

**Canvas** (`canvas-src/app/graphql/mutations/hide_assignment_grades.rb:59-67`):

```ruby
progress.process_job(
  assignment,
  :hide_submissions,
  { preserve_method_args: true, priority: Delayed::HIGH_PRIORITY },
  progress:,
  submission_ids: submissions_scope.pluck(:id),
  skip_content_participation_refresh: false
)
```

**The effect** (`canvas-src/app/models/abstract_assignment.rb:4428`):
`submissions.update_all(posted_at: nil, posted_comments_at: nil, updated_at: Time.zone.now)`.

**Lane 4 calls this** (`migration/crates/star-jobs/src/grading.rs`):

```rust
pub async fn enqueue_hide_submissions(
    db: &PgPool,
    user_id: Option<i64>,
    assignment_id: i64,
    submission_ids: Option<&[i64]>,
) -> Result<Job, ApiError>
```

**The patch** — the same shape as the posting:

```rust
let job = star_jobs::enqueue_hide_submissions(
    &state.db,
    Some(current_user.id),
    assignment.id,
    Some(&submission_ids),
).await?;
```

---

## 3. `Submission#process_bulk_update` — the bulk grade update

**Canvas** (`canvas-src/app/models/submission.rb:3385-3387`):

```ruby
def self.queue_bulk_update(context, section, grader, grade_data)
  progress = Progress.create!(context:, tag: "submissions_update")
  progress.process_job(self, :process_bulk_update,
                       { n_strand: ["submissions_bulk_update", context.global_id] },
                       context, section, grader, grade_data)
  progress
end
```

**The effect** (`canvas-src/app/models/submission.rb:3429-3440`):
`assignment.grade_student(...)` writes the score of each named submission.

**Lane 4 calls this** (`migration/crates/star-jobs/src/grading.rs`):

```rust
pub async fn enqueue_process_bulk_update(
    db: &PgPool,
    user_id: Option<i64>,
    course_id: i64,
    grades: &[BulkGrade],
) -> Result<Job, ApiError>
```

with

```rust
pub struct BulkGrade {
    pub assignment_id: i64,
    pub user_id: i64,
    pub score: Option<f64>,
    pub excuse: Option<bool>,
}
```

**The patch** — where the bulk grade request builds its grades:

```rust
let grades: Vec<star_jobs::BulkGrade> = grade_data
    .iter()
    .map(|(assignment_id, user_id, score, excuse)| star_jobs::BulkGrade {
        assignment_id: *assignment_id,
        user_id: *user_id,
        score: *score,
        excuse: *excuse,
    })
    .collect();
let job = star_jobs::enqueue_process_bulk_update(
    &state.db,
    Some(current_user.id),
    course.id,
    &grades,
).await?;
```

---

## What the jobs carry, and why

| job | tag | priority | attempts | strand |
|---|---|---|---|---|
| posting | `AbstractAssignment#post_submissions` | 0 (`HIGH_PRIORITY`) | 1 | none |
| hiding | `AbstractAssignment#hide_submissions` | 0 (`HIGH_PRIORITY`) | 1 | none |
| bulk update | `Submission#process_bulk_update` | 20 (`LOW_PRIORITY`) | 1 | `submissions_bulk_update/<course global id>` |

* The priorities are Canvas' (`canvas-src/config/initializers/delayed_job.rb:4-10`:
  `HIGH_PRIORITY = 0`, `LOW_PRIORITY = 20`). The posting and the hiding name
  `priority: Delayed::HIGH_PRIORITY` themselves; the bulk update takes the
  default of `Progress#process_job`
  (`canvas-src/app/models/progress.rb:125`).
* `max_attempts: 1` is the default of `Progress#process_job`
  (`canvas-src/app/models/progress.rb:125`); none of the three raises it.
* Only the bulk update names a strand
  (`canvas-src/app/models/submission.rb:3387`).

The handler payload is `{"assignment_id": N, "submission_ids": [...]}` for the
posting and the hiding, and `{"course_id": N, "grades": [...]}` for the bulk
update. The tag itself is the fallback of the worker's tag resolution, so the
row's `tag` column alone is enough to run the job.

---

## Two things lane 3 should know

1. **`grade_change_events.uuid` is `NOT NULL`** and four of the request
   path's inserts do not write it: the ones in
   `migration/crates/star-graphql/src/mutations_batch_g2.rs` at lines 607
   (`override_score_set`), 864 (`grade_status_set`), 909 (`sticker_set`) and
   966 (`student_entered_score_set`) name their columns without a `uuid`, so
   they fail the `NOT NULL` constraint of
   `migration/crates/star-db/migrations/0092_grade_change_audit.sql:21`.
   The other two inserts of that file — 1670 (`grades_posted`) and 2024 — do
   write one, the same way lane 4's handlers do.
   **These are lane 3's lines, so lane 4 has not touched them** — but a grade
   mutation that writes one of those four audit rows fails until the `uuid` is
   written.

2. **The grade posting and hiding also notify the students** in Canvas
   (`broadcast_notifications` and `create_alert_on_post`,
   `canvas-src/app/models/abstract_assignment.rb:4388-4393`). Lane 4 has not
   built that yet — the notification delivery is `star-notifications`, which is
   lane 4's, and it is still open. The grades themselves are posted and
   hidden; the alert is not sent yet.
