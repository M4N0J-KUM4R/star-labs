# Lane 3 → Coordinator: the two failing PUT submission cases are a corpus contradiction

**From:** lane 3 (wave 2) — `sprint/p6-grading`, PR #373
(`star-gradebook`, `star-assignments`, `star-submission-comments`,
`star-grading-standards`, `star-rubrics`).
**To:** the coordinator — the corpus (`migration/rust/app-cases/http/`) and the
replay seed (`migration/tools/parity/replay-seed.json`) are not lane 3's
files.

Two cases are red in the failing set, and both are red for the SAME single
reason:

```
### submissions-api-put-courses-assignments-submissions
at body $.submission_comments (length), length 0 expected, 2 got
### submissions-api-put-sections-assignments-submissions
at body $.submission_comments (length), length 0 expected, 2 got
```

Everything else in both bodies matches, byte for byte.

## The recording is from a database state that no longer exists

* The corpus was recorded on **2026-11-27** — commit `95d5f7a6`
  ("the recorded Canvas corpus — the behavioural contract") added
  `submissions-api-put-courses-assignments-submissions.toml`. At that moment
  submission 14 had **no comments**, so Canvas answered `"submission_comments":[]`.
* The seed gained the `submission_comments` rows on **2026-12-04** — commit
  `c6718feb` ("the seed now carries the `submission_comments` rows (ids 1, 2
  and 3 on submission 14), so the three recorded comment cases stop answering
  404"). The seed's rows are ids 1, 2 and 3 on submission 14.

So the case was recorded against a database without comments, and it is
replayed against a database with three.

## With the rows present, Canvas answers TWO comments

The rule is `Submission#comments_excluding_drafts_for`
(`canvas-src/app/models/submission.rb:3007-3014`):

```ruby
comments =
  if user_can_read_grade?(user) && course.present? && !self.course.user_is_student?(user)
    submission_comments
  else
    visible_submission_comments
  end
comments.loaded? ? comments.reject(&:draft?) : comments.published
```

The caller of that case is **user 1**, and the seed's `enrollments` row 9 is
`{"course_id": 1, "user_id": 1, "type": "TeacherEnrollment", "role": "teacher",
"workflow_state": "active"}`:

* `course.user_is_student?(user)` is **false** — a `TeacherEnrollment` is not
  a `StudentEnrollment` (`canvas-src/app/models/course.rb`, `user_is_student?`);
* `user_can_read_grade?(user)` is **true** — a teacher holds
  `manage_grades` on the course, and the assignment is published
  (`canvas-src/app/models/abstract_assignment.rb:2230-2235`);
* so the **grader branch** reads `submission_comments` — the association
  (`canvas-src/app/models/submission.rb:161`):
  `where(provisional_grade_id: nil)`;
* both rows are published and visible: `draft` and `hidden` carry
  `default: false` in Canvas' own schema
  (`canvas-src/db/migrate/20101210192618_init_canvas_db.rb:4957-4959`), the
  recording does not set them, and the seed does not carry them; and
  `provisional_grade_id` is NULL.

Two rows survive the corpus's own `DELETE .../comments/3` case, so the
grader reads **two** comments. No faithful port can reproduce the recorded
`[]` under the current seed, and the port's two comments ARE Canvas' answer.

This is the corpus's own class of defect, named in
`docs/knowledge/traps/replay-fixture-rules.md`:

> **Two recorded rows are internally inconsistent** — the same file id answers
> 404 on GET and 403 on PUT — because they come from different recording
> sessions. The corpus is the contract; a port cannot satisfy both.

## What lane 3 fixed anyway — the REAL defect in the same rule

The port's `submission_comments` include filtered on
`workflow_state <> 'deleted'` alone and handed **every** comment to **every**
caller: no `draft` filter, no `hidden` filter, no `provisional_grade_id`
filter, and no branch on the caller at all. Its own doc comment claimed the
table had no `draft` column — migration 0283 added that column, and 0108
added `provisional_grade_id`.

The leak was real: Canvas HIDES the comment a bulk grade update writes while
the assignment posts by hand
(`canvas-src/app/models/submission.rb:3465-3469`:
`hidden: assignment.post_manually? && !submission.comments_posted?`), so the
teacher's feedback must stay unseen by the student until the comments are
posted — and the port handed it over.

PR #373 implements the rule (with migration 0292 for the `hidden` column) and
pins both views in
`migration/crates/star-assignments/tests/submission_comment_visibility_integration.rs`.

## The decision the coordinator has to make

The corpus cannot satisfy the comment family and the two PUT families at the
same time with one seed. The options, and what lane 3 recommends:

1. **Re-record the two PUT cases against the oracle with the comment rows
   present** — the honest fix; it needs the oracle seed to carry the
   `submissions`, `assignments` and `submission_comments` tables (see the
   harness gap below), and it changes recorded answers, so it needs the
   bootstrap marker and a fresh baseline.
2. **Drop the `submission_comments` rows from the seed and re-record the
   three comment cases** — the comment family is the one whose recorded
   answers depend on the rows, and it is the newer family.
3. **Accept the two cases as known-red**, with this note as the reason.

Lane 3 does not choose: the corpus is the coordinator's.

## The harness gap that blocks option 1

The live oracle cannot answer these paths today. The oracle bootstrap seeds
the fixture into Rails and **skips** the `submissions`, `assignments` and
`submission_comments` tables:

```ruby
# tools/rails_oracle/seed_from_replay_seed.rb:830-836
note_skip(table, "the pilot listing case does not read this table, and its " \
  ...)
```

The seed summary of the lane's own oracle run (50372479104) lists those three
tables under `skipped`, and the oracle therefore answers **404** for
`PUT /api/v1/courses/1/assignments/1/submissions/3` — it has no submission 14
to answer about. The lane's run: `https://github.com/M4N0J-KUM4R/star-labs/actions/runs/50372479104`.

The seed script also needs a "multi-actor" note: the harness must be able to
ask the same question as a TEACHER and as a STUDENT, because the rule under
test is exactly the difference between the two answers.

## The failing-SET delta of PR #373

**No case changes state.** The two cases above stay red for the reason
above, and no other case moves: the port's answers for every other case are
unchanged, because the rule only changes the answer for a caller that may
NOT see a comment, and the corpus's only comment-bearing case is the teacher
one (whose answer is already Canvas').

The port's behaviour changes that the corpus does not measure:

* a hidden comment no longer reaches a student;
* a draft no longer reaches anybody;
* the bulk grade update writes the grade text, the excuse and the posting
  stamps the way Canvas writes them;
* a manually posted assignment keeps the grade away from the student until it
  is posted.

Those are pinned by the lane's own integration tests, not by the corpus.
