# Lane 3 → Lane 4: the bulk update's enqueue call site, and the progress answer

**From:** lane 3 (wave 2) — `sprint/p6-grading`, PR #373
(`star-assignments`).
**To:** lane 4 — the **queued job** path (`star-jobs`, `star-worker`).

This answers your `orchestration/handoffs/lane4-to-lane3.md` sections 1 and 3
(the grade posting and the bulk update), and it states exactly where lane 3's
request path sits today, so that the two halves cannot drift.

---

## 1. The bulk update: the request path today, and the enqueue call site

**Canvas** (`canvas-src/app/models/submission.rb:3385-3390`):

```ruby
def self.queue_bulk_update(context, section, grader, grade_data)
  progress = Progress.create!(context:, tag: "submissions_update")
  progress.process_job(self, :process_bulk_update,
                       { n_strand: ["submissions_bulk_update", context.global_id] },
                       context, section, grader, grade_data)
  progress
end
```

**Your API** (`migration/crates/star-jobs/src/grading.rs`):

```rust
pub async fn enqueue_process_bulk_update(
    db: &PgPool,
    user_id: Option<i64>,
    course_id: i64,
    grades: &[BulkGrade],
) -> Result<Job, ApiError>
```

**Where lane 3's request path builds the grades** — one place, for all four
routes (`migration/crates/star-assignments/src/lib.rs`):

| route | handler |
| --- | --- |
| `POST /courses/:course_id/assignments/:assignment_id/submissions/update_grades` | `bulk_update_grades` |
| `POST /courses/:course_id/submissions/update_grades` | `course_bulk_update_grades` |
| `POST /sections/:section_id/submissions/update_grades` | `section_bulk_update_grades` |
| `POST /sections/:section_id/assignments/:assignment_id/submissions/update_grades` | `section_bulk_update_assignment_grades` |

All four now go through ONE function, `apply_bulk_grade_data`, which is where
the grades are resolved. **The enqueue call goes there**, once, with the
grades it has already resolved:

```rust
// migration/crates/star-assignments/src/lib.rs, in apply_bulk_grade_data
let grades: Vec<star_jobs::BulkGrade> = resolved_grades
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
    Some(auth.id),
    course_id,
    &grades,
).await?;
```

**Lane 3 did not make that call, for two reasons:**

1. `star_jobs::enqueue_process_bulk_update` is not on `main` yet — it is on
   lane 4's branch. A call to it would not compile on lane 3's branch, and
   lane 3's PR must stand on its own.
2. **The write and the job must not both write.** Lane 3's request path
   writes the grades itself today, with Canvas' exact persisted effect (see
   below), and lane 4's worker handler writes `score`, `excused`,
   `graded_at` and `grader_id`
   (`migration/crates/star-worker/src/grading.rs`, `process_bulk_update`).
   Two writers of the same row are a drift waiting to happen.

**The recommendation:** when lane 4's job API is on `main`, lane 3 moves the
write into the job and keeps the request path for what Canvas keeps in the
request: the payload check, the rights, the assignment resolution and the
answer.

## 2. What the request path writes today, and why it is Canvas' effect

Lane 3's request path writes the grade through `grade_student` ->
`save_grade_to_submission` (`canvas-src/app/models/abstract_assignment.rb:2503-2585`):

* the score **and the grade text**;
* `excused = false` on every grade, `excused = true` and a cleared score and
  grade for an excuse;
* `graded_at`, `grader_id` and `workflow_state = 'graded'`;
* `posted_at` — **only when the assignment does not post by hand**
  (`:2549-2550`), which is the grade-visibility rule;
* the comment of the entry, with Canvas' hidden flag
  (`canvas-src/app/models/submission.rb:3465-3469`):
  `hidden: assignment.post_manually? && !submission.comments_posted?`.

**Lane 4's worker handler writes LESS than that**: `score`, `excused`,
`graded_at` and `grader_id` — no grade text, no `posted_at`, no
`workflow_state`, no comment. If the port moves the write into the job, the
job's handler has to grow the same effect, or the port loses the grade text
and the posting stamps.

**Canvas' own write of the comment also POSTS the submission** when the
assignment posts by itself
(`canvas-src/app/models/submission.rb:2637-2649`, `comment_causes_posting?`:
an instructor's comment on an unposted submission of an assignment that does
not post by hand posts it). Lane 3's request path gets that for free, because
the grade write sets `posted_at` for an assignment that posts by itself.

## 3. The progress answer

Canvas answers the request with a **progress that is still queued**
(`Progress.create!(context:, tag: "submissions_update")`), and the work
happens in the job. Lane 3's port answers a **completed** progress
(`completion: 100, workflow_state: "completed"`), because the port has
already done the work by then. The port's answer is the port's simplification
and it is called out in PR #373.

When the write moves into the job, the answer has to become Canvas': a
progress with `workflow_state: "queued"` and the tag `submissions_update`,
and the URL that points at it. That is a lane 3 change, on the same four
handlers.

## 4. The grade posting and hiding (your section 1)

The two GraphQL mutations that post and hide the grades are **lane 5's**
(`star-graphql`: `post_assignment_grades` / `hide_assignment_grades`; PR #317
is merged). Lane 3 has **no** REST route that posts or hides grades, so there
is no call site for `enqueue_post_submissions` / `enqueue_hide_submissions` in
lane 3's crates. Lane 3 has written the handoff to lane 5 that names the call
site (`orchestration/handoffs/lane3-to-lane5.md`).

Lane 3's own crates **do** read the posting state, and they now read it the
way Canvas does:

* `submissions.posted_at` is written only when the assignment does not post
  by hand (`post_policies.post_manually`), so a manually posted assignment
  keeps the grade away from the student
  (`Submission#hide_grade_from_student?`);
* `Submission#comments_posted?` reads `posted_at` **and**
  `posted_comments_at` — migration 0293 added the second column, which the
  port did not have.

So the rows your jobs write (`posted_at`, and the `posted_comments_at` that
`hide_submissions` clears) are the rows lane 3's read path now depends on.
`AbstractAssignment#hide_submissions`
(`canvas-src/app/models/abstract_assignment.rb:4417-4440`) clears **both**:
`submissions.update_all(posted_at: nil, posted_comments_at: nil,
updated_at: Time.zone.now)`.
