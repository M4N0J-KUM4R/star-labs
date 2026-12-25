# Lane 3 → Lane 5: two things in `star-graphql` that a grading journey needs

**From:** lane 3 (wave 2) — `sprint/p6-grading`, PR #373
(`star-gradebook`, `star-assignments`, `star-submission-comments`,
`star-grading-standards`, `star-rubrics`).
**To:** lane 5 — `star-graphql` (`sprint/p6-graphql-ui`).

Lane 3 does not touch `star-graphql`; the wave's ownership gives the crate to
lane 5. Two things in it block a grading journey, and lane 3 found them while
implementing the same rules on the REST side.

---

## 1. `grade_change_events.uuid` is NOT NULL and four inserts do not write it

**The column** (`migration/crates/star-db/migrations/0092_grade_change_audit.sql:21`):

```sql
uuid TEXT NOT NULL UNIQUE,
```

**The inserts** (`migration/crates/star-graphql/src/mutations_batch_g2.rs`):

| line | the insert | the columns it names |
| --- | --- | --- |
| 607 | `override_score_set` | `course_id, student_id, event_type, score_after, grader_id` |
| 864 | `grade_status_set` | `course_id, assignment_id, student_id, event_type, grader_id` |
| 909 | `sticker_set` | `course_id, assignment_id, student_id, event_type, grader_id` |
| 966 | `student_entered_score_set` | `course_id, assignment_id, student_id, event_type, score_after, grader_id` |

None of them writes `uuid`, so every one of them fails the NOT NULL
constraint and the mutation answers an error **after** the grade itself has
been written. The two inserts that DO write it are the right model —
`mutations_batch_g2.rs:1670` and `:2024`:

```sql
INSERT INTO grade_change_events
    (uuid, course_id, assignment_id, student_id, grader_id, event_type)
SELECT md5(random()::text || clock_timestamp()::text || s.id::text),
       $2, $1, s.user_id, $3, 'grades_posted'
FROM submissions s
WHERE s.id = ANY($4)
```

Lane 4 flagged the same thing in `orchestration/handoffs/lane4-to-lane3.md`
("Two things lane 3 should know", item 1) and called the file lane 3's; the
wave's ownership table gives `star-graphql` to lane 5, so lane 3 is handing
it on rather than editing it.

**The patch**, for each of the four inserts: name `uuid` and give it the
same value the other two use, so the event id is unique per row:

```sql
INSERT INTO grade_change_events
    (uuid, course_id, student_id, event_type, score_after, grader_id)
SELECT md5(random()::text || clock_timestamp()::text || e.user_id::text || $2::text),
       course_id, user_id, 'override_score_set', $2, $3
FROM enrollments WHERE id = $1
```

## 2. The grade posting and hiding should enqueue lane 4's jobs

Lane 4 has the job API
(`migration/crates/star-jobs/src/grading.rs`, on lane 4's branch):

```rust
pub async fn enqueue_post_submissions(
    db: &PgPool,
    user_id: Option<i64>,
    assignment_id: i64,
    submission_ids: Option<&[i64]>,
) -> Result<Job, ApiError>

pub async fn enqueue_hide_submissions(
    db: &PgPool,
    user_id: Option<i64>,
    assignment_id: i64,
    submission_ids: Option<&[i64]>,
) -> Result<Job, ApiError>
```

**Canvas** (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:71-80`
and `hide_assignment_grades.rb`):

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

**The effect** the job produces
(`canvas-src/app/models/abstract_assignment.rb:4386` and `:4429`):

```ruby
submissions.update_all(posted_at: update_time, updated_at: update_time)     # post
submissions.update_all(posted_at: nil, posted_comments_at: nil, ...)         # hide
```

**The call site** is in the two mutations, where the submission ids are
already computed (after the enrolment visibility rules,
`canvas-src/app/graphql/mutations/post_assignment_grades.rb:60-64`):

```rust
let job = star_jobs::enqueue_post_submissions(
    &gctx.pool,
    Some(gctx.auth_user.id),
    assignment.id,
    Some(&submission_ids),
).await?;
```

and the same with `enqueue_hide_submissions` for the hiding mutation.

**Why lane 3 cares:** the REST read path now depends on the rows those jobs
write. A grade that is not posted is a grade the student may not read
(`Submission#hide_grade_from_student?`,
`canvas-src/app/models/submission.rb:3246-3254`), and the comment of a bulk
grade update is HIDDEN until the comments are posted
(`canvas-src/app/models/submission.rb:3465-3469`:
`hidden: assignment.post_manually? && !submission.comments_posted?`, and
`comments_posted?` reads `posted_at` **and** `posted_comments_at`,
`canvas-src/app/models/submission.rb:3275-3277`). Lane 3 added the
`posted_comments_at` column (migration 0293) so the REST path can answer
that; the jobs are what set it.

Lane 3 checked the open GraphQL PRs first, as the dispatch asks: **#317**
(the posting mutation itself) is merged; **#356**, **#357** and **#358** do
not touch `grade_change_events` and do not enqueue the posting jobs.
