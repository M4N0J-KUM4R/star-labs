//! The grading queue — the canonical enqueue entry points for the three
//! grading jobs.
//!
//! Canvas hands all three to delayed job through a progress:
//!
//! ```ruby
//! progress.process_job(assignment, :post_submissions,
//!                      { preserve_method_args: true, priority: Delayed::HIGH_PRIORITY },
//!                      progress:, submission_ids:, posting_params:)
//! ```
//! (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:71-80`),
//! the same shape for the hiding
//! (`canvas-src/app/graphql/mutations/hide_assignment_grades.rb:59-67`) and
//! ```ruby
//! progress.process_job(self, :process_bulk_update,
//!                      { n_strand: ["submissions_bulk_update", context.global_id] },
//!                      context, section, grader, grade_data)
//! ```
//! (`canvas-src/app/models/submission.rb:3385-3387`). The delayed-job tag of
//! a progress job is the `Class#method` of the work it runs, so the tags are
//! `AbstractAssignment#post_submissions`, `AbstractAssignment#hide_submissions`
//! and `Submission#process_bulk_update`.
//!
//! The port keeps each tag in one place so that the producer (the request
//! path) and the consumer (`star-worker`'s handler registry) cannot drift
//! apart. The producer of these three is the **request** path — the GraphQL
//! mutations `postAssignmentGrades` and `hideAssignmentGrades` and the bulk
//! grade update — which another lane owns; the enqueue functions here are the
//! contract it calls.
//!
//! # What the job carries
//!
//! `post_submissions` and `hide_submissions` carry the **submission ids** the
//! request selected: Canvas works on those, not on every submission of the
//! assignment
//! (`canvas-src/app/models/abstract_assignment.rb:4368-4373`). The request
//! picks them after the enrolment visibility rules
//! (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:60-64`), so
//! the job — not the handler — decides which students are affected.
//!
//! `process_bulk_update` carries the grades themselves: the assignment, the
//! student, the score and whether the submission is excused.

use serde_json::{json, Value};
use sqlx::PgPool;

use crate::{ApiError, Job};

/// Canvas' tag for the grade posting job.
///
/// `progress.process_job(assignment, :post_submissions, ...)`
/// (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:73`).
pub const POST_SUBMISSIONS_TAG: &str = "AbstractAssignment#post_submissions";

/// Canvas' tag for the grade hiding job.
///
/// `progress.process_job(assignment, :hide_submissions, ...)`
/// (`canvas-src/app/graphql/mutations/hide_assignment_grades.rb:62`).
pub const HIDE_SUBMISSIONS_TAG: &str = "AbstractAssignment#hide_submissions";

/// Canvas' tag for the bulk grade update job.
///
/// `progress.process_job(self, :process_bulk_update, ...)`
/// (`canvas-src/app/models/submission.rb:3387`).
pub const PROCESS_BULK_UPDATE_TAG: &str = "Submission#process_bulk_update";

/// Canvas' `Delayed::HIGH_PRIORITY`.
///
/// The gem's priority numbers count the other way round: the LOWER the
/// priority, the HIGHER the number
/// (`delayed_job.rb:4-10`: `HIGH_PRIORITY = 0`, `NORMAL_PRIORITY = 10`,
/// `LOW_PRIORITY = 20`, `LOWER_PRIORITY = 50`). The posting and the hiding are
/// `Delayed::HIGH_PRIORITY` jobs
/// (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:73`), so their
/// rows carry 0.
pub const HIGH_PRIORITY: i32 = 0;

/// Canvas' `Delayed::LOW_PRIORITY`.
///
/// The bulk update does not name a priority, so it takes the one
/// `Progress#process_job` defaults to
/// (`canvas-src/app/models/progress.rb:125`: `reverse_merge(max_attempts: 1,
/// priority: Delayed::LOW_PRIORITY)`), which is 20.
pub const LOW_PRIORITY: i32 = 20;

/// Canvas' `max_attempts` for these jobs.
///
/// `Progress#process_job` defaults to `max_attempts: 1`
/// (`canvas-src/app/models/progress.rb:125`) and none of the three raises it,
/// so each job runs once and a failure is permanent.
pub const GRADING_MAX_ATTEMPTS: i32 = 1;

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

/// The handler string of a posting or a hiding job: the tag and the payload
/// that names the assignment and the submissions.
pub fn grading_handler(tag: &str, assignment_id: i64, submission_ids: Option<&[i64]>) -> String {
    let mut payload = json!({ "assignment_id": assignment_id });
    if let Some(ids) = submission_ids {
        payload["submission_ids"] = json!(ids);
    }
    format!("{tag} {payload}")
}

/// The strand of the bulk update job of a course.
///
/// Canvas' `n_strand: ["submissions_bulk_update", context.global_id]`
/// (`canvas-src/app/models/submission.rb:3387`) becomes the strand
/// `submissions_bulk_update/<global id of the course>` — the gem joins the
/// two parts with a slash.
///
/// The global id of a Canvas record is `(shard id * 10000000000000) + local id`
/// (`canvas-src/app/controllers/page_views_controller.rb:568`); the port has
/// one shard, so the global id of a course is `10000000000000 + id`.
pub fn bulk_update_strand(course_id: i64) -> String {
    format!("submissions_bulk_update/{}", 10_000_000_000_000 + course_id)
}

/// Enqueue the grade posting job of an assignment.
///
/// The row is durable: it is the record that the grades are still pending.
/// The `star-worker` process claims it, runs
/// `AbstractAssignment#post_submissions` and writes the `posted_at` of the
/// named submissions.
pub async fn enqueue_post_submissions(
    db: &PgPool,
    user_id: Option<i64>,
    assignment_id: i64,
    submission_ids: Option<&[i64]>,
) -> Result<Job, ApiError> {
    enqueue_grading(
        db,
        POST_SUBMISSIONS_TAG,
        user_id,
        assignment_id,
        submission_ids,
        None,
    )
    .await
}

/// Enqueue the grade hiding job of an assignment.
///
/// The worker claims it, runs `AbstractAssignment#hide_submissions` and
/// clears the `posted_at` of the named submissions.
pub async fn enqueue_hide_submissions(
    db: &PgPool,
    user_id: Option<i64>,
    assignment_id: i64,
    submission_ids: Option<&[i64]>,
) -> Result<Job, ApiError> {
    enqueue_grading(
        db,
        HIDE_SUBMISSIONS_TAG,
        user_id,
        assignment_id,
        submission_ids,
        None,
    )
    .await
}

/// Enqueue the bulk grade update job of a course.
///
/// The worker claims it, runs `Submission#process_bulk_update` and writes the
/// scores of the named submissions.
pub async fn enqueue_process_bulk_update(
    db: &PgPool,
    user_id: Option<i64>,
    course_id: i64,
    grades: &[BulkGrade],
) -> Result<Job, ApiError> {
    let payload = json!({
        "course_id": course_id,
        "grades": grades
            .iter()
            .map(|grade| {
                json!({
                    "assignment_id": grade.assignment_id,
                    "user_id": grade.user_id,
                    "score": grade.score,
                    "excuse": grade.excuse,
                })
            })
            .collect::<Vec<Value>>(),
    });
    let handler = format!("{PROCESS_BULK_UPDATE_TAG} {payload}");

    let job: Job = sqlx::query_as(
        r#"
        INSERT INTO jobs (tag, workflow_state, progress, user_id, context_type, context_id,
                          handler, strand, singleton, max_concurrent, priority,
                          attempts, max_attempts, run_at, queue)
        VALUES ($1, 'queued', 0, $2, 'Course', $3, $4, $5, NULL, 1, $6, 0, $7, now(),
                'canvas_queue')
        RETURNING id, tag, workflow_state, progress, created_at, updated_at,
                  user_id, context_type, context_id
        "#,
    )
    .bind(PROCESS_BULK_UPDATE_TAG)
    .bind(user_id)
    .bind(course_id)
    .bind(&handler)
    .bind(bulk_update_strand(course_id))
    .bind(LOW_PRIORITY)
    .bind(GRADING_MAX_ATTEMPTS)
    .fetch_one(db)
    .await?;

    Ok(job)
}

/// Enqueue a posting or a hiding job.
///
/// Neither of the two names a strand: Canvas runs them at
/// `Delayed::HIGH_PRIORITY` with no strand of their own
/// (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:73`).
async fn enqueue_grading(
    db: &PgPool,
    tag: &str,
    user_id: Option<i64>,
    assignment_id: i64,
    submission_ids: Option<&[i64]>,
    strand: Option<String>,
) -> Result<Job, ApiError> {
    let handler = grading_handler(tag, assignment_id, submission_ids);

    let job: Job = sqlx::query_as(
        r#"
        INSERT INTO jobs (tag, workflow_state, progress, user_id, context_type, context_id,
                          handler, strand, singleton, max_concurrent, priority,
                          attempts, max_attempts, run_at, queue)
        VALUES ($1, 'queued', 0, $2, 'AbstractAssignment', $3, $4, $5, NULL, 1, $6, 0, $7, now(),
                'canvas_queue')
        RETURNING id, tag, workflow_state, progress, created_at, updated_at,
                  user_id, context_type, context_id
        "#,
    )
    .bind(tag)
    .bind(user_id)
    .bind(assignment_id)
    .bind(&handler)
    .bind(&strand)
    .bind(HIGH_PRIORITY)
    .bind(GRADING_MAX_ATTEMPTS)
    .fetch_one(db)
    .await?;

    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tags_are_the_canvas_tags() {
        assert_eq!(POST_SUBMISSIONS_TAG, "AbstractAssignment#post_submissions");
        assert_eq!(HIDE_SUBMISSIONS_TAG, "AbstractAssignment#hide_submissions");
        assert_eq!(PROCESS_BULK_UPDATE_TAG, "Submission#process_bulk_update");
    }

    #[test]
    fn the_handler_carries_the_assignment_and_the_submissions() {
        let handler = grading_handler(POST_SUBMISSIONS_TAG, 7, Some(&[1, 2]));
        assert_eq!(
            handler,
            "AbstractAssignment#post_submissions {\"assignment_id\":7,\"submission_ids\":[1,2]}"
        );
    }

    #[test]
    fn a_handler_without_submissions_carries_only_the_assignment() {
        let handler = grading_handler(HIDE_SUBMISSIONS_TAG, 7, None);
        assert_eq!(
            handler,
            "AbstractAssignment#hide_submissions {\"assignment_id\":7}"
        );
    }

    #[test]
    fn the_strand_of_the_bulk_update_names_the_course() {
        assert_eq!(
            bulk_update_strand(3),
            "submissions_bulk_update/10000000000003"
        );
    }

    #[test]
    fn the_priorities_are_canvas_priorities() {
        // `delayed_job.rb:4-10`: HIGH_PRIORITY = 0, LOW_PRIORITY = 20.
        assert_eq!(HIGH_PRIORITY, 0);
        assert_eq!(LOW_PRIORITY, 20);
        assert_eq!(GRADING_MAX_ATTEMPTS, 1);
    }
}
