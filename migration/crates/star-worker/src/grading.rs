//! The grading jobs — the ones that release a grade to the students, the ones
//! that take it back, and the ones that write a grade in bulk.
//!
//! Canvas hands all three to delayed job through a progress:
//!
//! ```ruby
//! progress.process_job(assignment, :post_submissions, ...)
//! ```
//! (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:73`,
//! `canvas-src/app/graphql/mutations/hide_assignment_grades.rb:62`,
//! `canvas-src/app/models/submission.rb:3387`). The delayed-job tag of a
//! progress job is the `Class#method` of the work it runs, so the tags are
//! `AbstractAssignment#post_submissions`, `AbstractAssignment#hide_submissions`
//! and `Submission#process_bulk_update`.
//!
//! # The effect
//!
//! A queued row is not an effect. The effects are:
//!
//! * **posting** — the assignment's submissions carry a `posted_at`, which is
//!   what releases the grade to the student
//!   (`canvas-src/app/models/abstract_assignment.rb:4386`:
//!   `submissions.update_all(posted_at: update_time, updated_at: update_time)`,
//!   and `canvas-src/app/models/submission.rb:3271-3273`, where the grade is
//!   only visible once the submission is posted);
//! * **hiding** — the `posted_at` is cleared, so the grade disappears from the
//!   students' view
//!   (`canvas-src/app/models/abstract_assignment.rb:4428`). Canvas clears the
//!   `posted_comments_at` in the same breath; the port has no such column
//!   and no posted-comments state, so clearing the grade is the whole of the
//!   effect the port can carry;
//! * **a bulk update** — the scores of the named submissions are written
//!   (`canvas-src/app/models/submission.rb:3429-3440`, where
//!   `assignment.grade_student` writes the score).
//!
//! # Which submissions the jobs touch
//!
//! Canvas works on the assignment's **active** submissions
//! (`canvas-src/app/models/abstract_assignment.rb:4368-4373`). The port's
//! `submissions.deleted` column is nullable and the port never writes it, so
//! "not deleted" is `deleted IS NOT TRUE` — a plain `deleted = false` would
//! match nothing at all and the job would report success while doing nothing.
//!
//! # Idempotence
//!
//! The queue retries, and a job can be enqueued twice, so a handler must be
//! safe to run again. Canvas itself is careful about this: it collects the
//! submissions that were *not* posted yet **before** the update
//! (`previously_unposted_submissions = submissions.unposted.to_a`,
//! `canvas-src/app/models/abstract_assignment.rb:4385`) and only alerts the
//! students for those. The port does the same: the audit trail is written for
//! the submissions that changed, so a second run writes nothing new.

use chrono::Utc;
use serde_json::Value;
use sqlx::PgPool;

use crate::handlers::{JobCtx, JobError};

// The tags live in the crate that enqueues the jobs — `star-jobs` — so that
// the producer and this handler cannot drift apart.
use star_jobs::PROCESS_BULK_UPDATE_TAG;

/// The assignment a grading job works on.
///
/// The job's context is the assignment Canvas' progress was created on, and
/// the handler payload names it as well; either one is enough.
fn assignment_id(ctx: &JobCtx<'_>) -> Result<i64, JobError> {
    ctx.payload
        .get("assignment_id")
        .and_then(Value::as_i64)
        .or_else(|| ctx.target_id())
        .ok_or_else(|| JobError::Permanent(format!("the {} job names no assignment", ctx.tag)))
}

/// The submissions a posting or a hiding job works on.
///
/// Canvas works on the submissions the request selected: the job carries
/// `submission_ids`, and `submission_ids: nil` means every active submission
/// of the assignment
/// (`canvas-src/app/models/abstract_assignment.rb:4368-4373`,
/// `canvas-src/app/models/abstract_assignment.rb:4418-4423`). The request
/// picks them after the enrolment visibility rules
/// (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:60-64`), so
/// the job — not the handler — decides which students are affected.
fn submission_ids(ctx: &JobCtx<'_>) -> Option<Vec<i64>> {
    let ids = ctx.payload.get("submission_ids")?.as_array()?;
    Some(ids.iter().filter_map(Value::as_i64).collect())
}

/// The course of an assignment, and whether the assignment is there at all.
async fn assignment_course(db: &PgPool, assignment_id: i64) -> Result<Option<i64>, JobError> {
    let row: Option<(i64,)> = sqlx::query_as("SELECT course_id FROM assignments WHERE id = $1")
        .bind(assignment_id)
        .fetch_optional(db)
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "reading the course of assignment {assignment_id} failed: {error}"
            ))
        })?;
    Ok(row.map(|(course_id,)| course_id))
}

/// Post the assignment's submissions — release the grades to the students.
///
/// Canvas `AbstractAssignment#post_submissions`
/// (`canvas-src/app/models/abstract_assignment.rb:4367-4414`).
///
/// The effect is the `posted_at` stamp on the assignment's active submissions.
/// The audit trail is written for the submissions that were *not* posted
/// before the run, so a retry or a repeated job writes nothing twice.
pub async fn post_submissions(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    let assignment_id = assignment_id(ctx)?;
    let Some(course_id) = assignment_course(ctx.db, assignment_id).await? else {
        // Canvas destroys a job row whose record is gone
        // (`canvas-src/config/initializers/delayed_job.rb:113-118`).
        return Err(JobError::Discard(format!(
            "assignment {assignment_id} is gone"
        )));
    };

    let posted_at = Utc::now();
    let mut tx = ctx.db.begin().await.map_err(|error| {
        JobError::Retryable(format!("starting the posting transaction failed: {error}"))
    })?;

    // Canvas collects the not-yet-posted submissions BEFORE the update
    // (`canvas-src/app/models/abstract_assignment.rb:4385`); the port needs
    // the same set, so that the audit trail of a repeated run stays empty.
    let selected = submission_ids(ctx);
    let newly_posted: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM submissions
          WHERE assignment_id = $1
            AND deleted IS NOT TRUE
            AND posted_at IS NULL
            AND ($2::bigint[] IS NULL OR id = ANY($2))
          ORDER BY id",
    )
    .bind(assignment_id)
    .bind(&selected)
    .fetch_all(&mut *tx)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading the unposted submissions of assignment {assignment_id} failed: {error}"
        ))
    })?;

    // The effect itself: `submissions.update_all(posted_at: update_time,
    // updated_at: update_time)` (`canvas-src/app/models/abstract_assignment.rb:4386`).
    //
    // `posted_at` is a naive timestamp and `updated_at` a timestamp with a
    // zone (`star-db/migrations/0223_canvas_schema_tables_a.sql`), so the two
    // are bound in the two shapes they hold.
    sqlx::query(
        "UPDATE submissions
            SET posted_at = $2, updated_at = $3
          WHERE assignment_id = $1
            AND deleted IS NOT TRUE
            AND posted_at IS NULL
            AND ($4::bigint[] IS NULL OR id = ANY($4))",
    )
    .bind(assignment_id)
    .bind(posted_at.naive_utc())
    .bind(posted_at)
    .bind(&selected)
    .execute(&mut *tx)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "posting the submissions of assignment {assignment_id} failed: {error}"
        ))
    })?;

    // The port's own audit trail, one `grades_posted` event per newly posted
    // submission (the same shape the request path writes,
    // `star-graphql/src/mutations_batch_g2.rs:1668-1678`).
    if !newly_posted.is_empty() {
        sqlx::query(
            "INSERT INTO grade_change_events
                (uuid, course_id, assignment_id, student_id, grader_id, event_type)
            SELECT md5(random()::text || clock_timestamp()::text || s.id::text),
                   $2, $1, s.user_id, $3, 'grades_posted'
            FROM submissions s
            WHERE s.id = ANY($4)",
        )
        .bind(assignment_id)
        .bind(course_id)
        .bind(ctx.user_id)
        .bind(&newly_posted)
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "writing the audit trail of assignment {assignment_id} failed: {error}"
            ))
        })?;
    }

    tx.commit().await.map_err(|error| {
        JobError::Retryable(format!(
            "committing the posting of assignment {assignment_id} failed: {error}"
        ))
    })?;

    Ok(())
}

/// Hide the assignment's submissions — take the grades back from the students.
///
/// Canvas `AbstractAssignment#hide_submissions`
/// (`canvas-src/app/models/abstract_assignment.rb:4417-4435`).
///
/// The effect is the cleared `posted_at` of the assignment's active
/// submissions. Clearing a stamp that is already clear is the same state, so a
/// repeated run writes no second audit row.
///
/// Canvas clears the `posted_comments_at` in the same breath
/// (`canvas-src/app/models/abstract_assignment.rb:4428`); the port has no such
/// column, so clearing the grade is the whole of the effect it can carry.
pub async fn hide_submissions(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    let assignment_id = assignment_id(ctx)?;
    let Some(course_id) = assignment_course(ctx.db, assignment_id).await? else {
        return Err(JobError::Discard(format!(
            "assignment {assignment_id} is gone"
        )));
    };

    let hidden_at = Utc::now();

    let mut tx = ctx.db.begin().await.map_err(|error| {
        JobError::Retryable(format!("starting the hiding transaction failed: {error}"))
    })?;

    // The submissions that are posted right now — the ones the hiding
    // actually takes back. The set is read before the update, so a second run
    // finds it empty and writes no second audit row.
    let selected = submission_ids(ctx);
    let posted: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM submissions
          WHERE assignment_id = $1
            AND deleted IS NOT TRUE
            AND posted_at IS NOT NULL
            AND ($2::bigint[] IS NULL OR id = ANY($2))
          ORDER BY id",
    )
    .bind(assignment_id)
    .bind(&selected)
    .fetch_all(&mut *tx)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading the posted submissions of assignment {assignment_id} failed: {error}"
        ))
    })?;

    // The effect: `submissions.update_all(posted_at: nil, posted_comments_at:
    // nil, updated_at: Time.zone.now)`
    // (`canvas-src/app/models/abstract_assignment.rb:4428`).
    //
    // The port clears `posted_at` only: it has no `posted_comments_at`
    // column. Canvas keeps the two apart — `posted?` is the grade, and
    // `comments_posted?` is the comments
    // (`canvas-src/app/models/submission.rb:3271-3277`) — and the port has no
    // posted-comments state at all, so clearing the grade is the whole of the
    // effect the port can carry. The column belongs to `star-db`, which this
    // lane does not own.
    sqlx::query(
        "UPDATE submissions
            SET posted_at = NULL,
                updated_at = $2
          WHERE assignment_id = $1
            AND deleted IS NOT TRUE
            AND ($3::bigint[] IS NULL OR id = ANY($3))",
    )
    .bind(assignment_id)
    .bind(hidden_at)
    .bind(&selected)
    .execute(&mut *tx)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "hiding the submissions of assignment {assignment_id} failed: {error}"
        ))
    })?;

    if !posted.is_empty() {
        sqlx::query(
            "INSERT INTO grade_change_events
                (uuid, course_id, assignment_id, student_id, grader_id, event_type)
            SELECT md5(random()::text || clock_timestamp()::text || s.id::text),
                   $2, $1, s.user_id, $3, 'grades_hidden'
            FROM submissions s
            WHERE s.id = ANY($4)",
        )
        .bind(assignment_id)
        .bind(course_id)
        .bind(ctx.user_id)
        .bind(&posted)
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "writing the audit trail of assignment {assignment_id} failed: {error}"
            ))
        })?;
    }

    tx.commit().await.map_err(|error| {
        JobError::Retryable(format!(
            "committing the hiding of assignment {assignment_id} failed: {error}"
        ))
    })?;

    Ok(())
}

/// One grade of a bulk update.
#[derive(Debug, Clone)]
pub struct BulkGrade {
    /// The assignment the grade belongs to.
    pub assignment_id: i64,
    /// The student the grade belongs to.
    pub user_id: i64,
    /// The score, in points. `None` leaves the score alone.
    pub score: Option<f64>,
    /// Whether the submission is excused.
    pub excuse: Option<bool>,
}

/// Apply a bulk grade update — write the scores of the named submissions.
///
/// Canvas `Submission.process_bulk_update`
/// (`canvas-src/app/models/submission.rb:3391-3490`), whose effect is the
/// score of each named submission
/// (`canvas-src/app/models/submission.rb:3429-3440`).
///
/// A submission that already carries the score it is asked for is left alone,
/// so the same update applied twice writes the same row twice — not two
/// different rows.
pub async fn process_bulk_update(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    let course_id = ctx
        .payload
        .get("course_id")
        .and_then(Value::as_i64)
        .or(ctx.context_id)
        .ok_or_else(|| JobError::Permanent(format!("the {} job names no course", ctx.tag)))?;

    let grades = bulk_grades(&ctx.payload)?;

    let mut tx = ctx.db.begin().await.map_err(|error| {
        JobError::Retryable(format!(
            "starting the bulk update transaction failed: {error}"
        ))
    })?;

    for grade in &grades {
        let submission: Option<(i64, Option<f64>, Option<bool>)> = sqlx::query_as(
            "SELECT s.id, s.score::float8, s.excused
               FROM submissions s
               JOIN assignments a ON a.id = s.assignment_id
              WHERE s.assignment_id = $1
                AND s.user_id = $2
                AND s.deleted IS NOT TRUE
                AND a.course_id = $3",
        )
        .bind(grade.assignment_id)
        .bind(grade.user_id)
        .bind(course_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "reading the submission of assignment {} and user {} failed: {error}",
                grade.assignment_id, grade.user_id
            ))
        })?;

        let Some((submission_id, score, excused)) = submission else {
            // Canvas collects the ids it could not match and reports them
            // (`missing_ids`, `canvas-src/app/models/submission.rb:3392`).
            // The port reports them in the job's error, so the row is not
            // silently short of a grade.
            return Err(JobError::Permanent(format!(
                "assignment {} has no submission for user {}",
                grade.assignment_id, grade.user_id
            )));
        };

        let next_score = grade.score.or(score);
        let next_excused = grade.excuse.unwrap_or(excused.unwrap_or(false));

        // A grade that is already the grade the update asks for changes
        // nothing, and writes no audit row — the repeated request must not
        // leave a second copy of the same event behind.
        if next_score == score && next_excused == excused.unwrap_or(false) {
            continue;
        }

        sqlx::query(
            "UPDATE submissions
                SET score = $2,
                    excused = $3,
                    graded_at = now(),
                    grader_id = $4,
                    updated_at = now()
              WHERE id = $1",
        )
        .bind(submission_id)
        .bind(next_score)
        .bind(next_excused)
        .bind(ctx.user_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "writing the grade of submission {submission_id} failed: {error}"
            ))
        })?;

        sqlx::query(
            "INSERT INTO grade_change_events
                (uuid, course_id, assignment_id, student_id, grader_id, event_type,
                 score_before, score_after, excused_before, excused_after)
            VALUES (md5(random()::text || clock_timestamp()::text || $1::text),
                    $2, $3, $4, $5, 'grade_updated', $6, $7, $8, $9)",
        )
        .bind(submission_id)
        .bind(course_id)
        .bind(grade.assignment_id)
        .bind(grade.user_id)
        .bind(ctx.user_id)
        .bind(score)
        .bind(next_score)
        // `excused_before` and `excused_after` are `NOT NULL`
        // (`star-db/migrations/0092_grade_change_audit.sql:33-34`), so a
        // submission that was never excused is written as "not excused".
        .bind(excused.unwrap_or(false))
        .bind(next_excused)
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "writing the audit trail of submission {submission_id} failed: {error}"
            ))
        })?;
    }

    tx.commit().await.map_err(|error| {
        JobError::Retryable(format!(
            "committing the bulk update of course {course_id} failed: {error}"
        ))
    })?;

    Ok(())
}

/// The grades a bulk update job carries.
fn bulk_grades(payload: &Value) -> Result<Vec<BulkGrade>, JobError> {
    let raw = payload
        .get("grades")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            JobError::Permanent(format!(
                "the {} job carries no grades",
                PROCESS_BULK_UPDATE_TAG
            ))
        })?;

    let mut grades = Vec::with_capacity(raw.len());
    for entry in raw {
        let assignment_id = entry.get("assignment_id").and_then(Value::as_i64);
        let user_id = entry.get("user_id").and_then(Value::as_i64);
        let (Some(assignment_id), Some(user_id)) = (assignment_id, user_id) else {
            return Err(JobError::Permanent(
                "a grade of the bulk update names no assignment or no user".to_string(),
            ));
        };
        grades.push(BulkGrade {
            assignment_id,
            user_id,
            score: entry.get("score").and_then(Value::as_f64),
            excuse: entry.get("excuse").and_then(Value::as_bool),
        });
    }

    Ok(grades)
}

#[cfg(test)]
mod tests {
    use super::*;
    use star_jobs::{HIDE_SUBMISSIONS_TAG, POST_SUBMISSIONS_TAG};

    #[test]
    fn the_registry_runs_the_tags_of_this_module() {
        // The registry matches the tag as a literal; the two must not drift
        // apart.
        let registry =
            std::fs::read_to_string("src/handlers.rs").expect("the handler registry of this crate");
        for tag in [
            POST_SUBMISSIONS_TAG,
            HIDE_SUBMISSIONS_TAG,
            PROCESS_BULK_UPDATE_TAG,
        ] {
            assert!(
                registry.contains(&format!("\"{tag}\" =>")),
                "the registry does not run {tag}"
            );
        }
    }

    #[test]
    fn the_bulk_grades_are_read_from_the_payload() {
        let payload = serde_json::json!({
            "course_id": 7,
            "grades": [
                { "assignment_id": 1, "user_id": 2, "score": 9.5 },
                { "assignment_id": 1, "user_id": 3, "excuse": true }
            ]
        });
        let grades = bulk_grades(&payload).expect("the payload names two grades");
        assert_eq!(grades.len(), 2);
        assert_eq!(grades[0].assignment_id, 1);
        assert_eq!(grades[0].user_id, 2);
        assert_eq!(grades[0].score, Some(9.5));
        assert_eq!(grades[0].excuse, None);
        assert_eq!(grades[1].user_id, 3);
        assert_eq!(grades[1].score, None);
        assert_eq!(grades[1].excuse, Some(true));
    }

    #[test]
    fn a_bulk_update_without_grades_is_refused() {
        let error = bulk_grades(&serde_json::json!({ "course_id": 7 }))
            .expect_err("a payload without grades names no grade");
        assert!(error.message().contains("carries no grades"));
    }

    #[test]
    fn a_grade_without_an_assignment_is_refused() {
        let error = bulk_grades(&serde_json::json!({
            "grades": [ { "user_id": 2, "score": 1.0 } ]
        }))
        .expect_err("a grade without an assignment names no grade");
        assert!(error.message().contains("names no assignment or no user"));
    }
}
