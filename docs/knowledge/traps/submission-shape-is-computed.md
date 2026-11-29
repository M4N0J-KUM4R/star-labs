---
tags: [trap, submissions, canvas-semantics]
---
# Trap: a submission is not a row — it is a computed shape

**Status: FIXED in `6bc554b8`** — the port answered a different body than
Canvas for the whole submissions family. This note records the parts that
are not obvious from the schema.

`app/models/submission.rb` has a `late` column, but `late?` is a
**computed method** (`app/models/submission.rb:2816`):

```ruby
def late?
  return false if excused?
  return false if custom_grade_status_id
  return late_policy_status == "late" if late_policy_status.present?
  submitted_at.present? && past_due?
end
```

So does `missing?` (`:2825`) and `seconds_late` (`:2854`). A port that
reads the column answers a different thing whenever the two disagree —
which is every submission that was submitted on time, excused, or graded.

The rest of the shape:

| field | where it comes from |
|---|---|
| `grade` | the `grade` column — **not** the score as text |
| `entered_grade` | `grade` when `score == entered_score`, else the score converted by the grading scheme (`app/models/submission.rb:2841`) |
| `entered_score` | `score + points_deducted` (`app/models/submission.rb:2841`) |
| `excused` | the raw column — **nullable** in Canvas, so "never excused" is `null`, not `false` (`lib/api/v1/submission.rb:222`) |
| `grade_matches_current_submission` | the column, sent as `value != false`, so a NULL column reads `true` (`lib/api/v1/submission.rb:288-290`) |
| `preview_url` | absolute, `{host}/courses/{c}/assignments/{a}/submissions/{u}?preview=1&version=1` |
| `submission_comments`, `all_submissions` | only on the **update** answer (`:1046-1094`); `all_submissions` carries the submission again *without* the comments |

**The two rights on `update`.** The action asks for `:grade` when the
request carries a `submission` or a `rubric_assessment` parameter and for
the weaker `:comment` right otherwise
(`app/controllers/submissions_api_controller.rb:899-903`). `:grade` is
`manage_grades` on the assignment's context; `:comment` is the
submission's own student **or** anybody with `manage_grades`
(`app/models/submission.rb:599`, `:613`). A request with no grade at all
writes nothing and still answers the submission (`:947-950`).

**The section twin is the same controller.** `config/routes.rb:1545`
draws `sections/...` at the same `submissions_api` actions; only the
context changes, so the section answers for the section's students and
checks the rights against the section's course.

**The list is `index`, not `for_students`.** `index` asks for
`manage_grades` or `view_all_grades` on the context
(`app/controllers/submissions_api_controller.rb:256`) and answers one
submission per student of the context, ordered by user id. `for_students`
is the other route (`/students/submissions`) and has the tri-level
teacher/observer/self visibility.
