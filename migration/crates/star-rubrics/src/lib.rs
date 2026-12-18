//! star-rubrics: rubrics, criteria, ratings, and rubric assessments.
//!
//! Implements Canvas-style rubrics API with teacher-based access control.

use axum::{
    extract::{Path, RawQuery, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use star_auth::AuthUser;
use star_common::{ApiError, ApiJson, AppState};

use crate::rubrics_api::is_account_admin;

mod rubrics_api;

// Server-rendered UI loaders + the shared assessment write (star-ui, issue
// #108): pub fns extracted the same way star-conversations did, so the
// SpeedGrader rubric panel reuses this crate's INSERT shape instead of
// forking it.
pub mod ui;

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

/// Rubric record.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Rubric {
    pub id: i64,
    pub course_id: i64,
    pub title: String,
    pub points_possible: f64,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Canvas `Api::V1::Rubric#rubric_json`
/// (`canvas-src/lib/api/v1/rubric.rb:49-56`).
///
/// The fields are `API_ALLOWED_RUBRIC_OUTPUT_FIELDS`
/// (`canvas-src/lib/api/v1/rubric.rb:27-43`) and the replay compares the body
/// as TEXT, so the order is the one Canvas writes:
/// `id, title, context_id, context_type, points_possible, reusable, public,
/// read_only, free_form_criterion_comments, hide_score_total, data,
/// rating_order, button_display`.
#[derive(Debug, Clone, Serialize)]
pub struct RubricApiJson {
    pub id: i64,
    pub title: String,
    /// Canvas' `context_id` — the course or the account the rubric belongs to.
    pub context_id: i64,
    /// Canvas' `context_type`.
    pub context_type: String,
    pub points_possible: f64,
    pub reusable: Option<bool>,
    pub public: Option<bool>,
    pub read_only: Option<bool>,
    pub free_form_criterion_comments: Option<bool>,
    pub hide_score_total: Option<bool>,
    /// Canvas' `data` — the criteria of the rubric, as JSON
    /// (`canvas-src/app/models/rubric.rb:77` serializes the column).
    pub data: Option<Vec<CanvasCriterion>>,
    pub rating_order: String,
    pub button_display: String,
}

/// A criterion in Canvas' `data` shape
/// (`canvas-src/app/models/rubric.rb:481-520`): the fields in the order
/// Canvas writes them.
///
/// Canvas mints the criterion id itself (`unique_item_id`,
/// `canvas-src/app/models/rubric.rb:349-356`) — `"<rubric id>_<random>"` —
/// and the port keeps its own integer ids, so the port renders its id as
/// the string Canvas renders.
#[derive(Debug, Clone, Serialize)]
pub struct CanvasCriterion {
    pub description: String,
    pub long_description: Option<String>,
    pub points: f64,
    pub id: String,
    pub criterion_use_range: bool,
    pub generated: bool,
    pub ratings: Vec<CanvasCriterionRating>,
}

/// A rating in Canvas' `data` shape
/// (`canvas-src/app/models/rubric.rb:440-448`).
#[derive(Debug, Clone, Serialize)]
pub struct CanvasCriterionRating {
    pub description: String,
    pub long_description: Option<String>,
    pub points: f64,
    pub criterion_id: String,
    pub id: String,
}

/// The row the API shape is built from.
#[derive(Debug, sqlx::FromRow)]
pub struct RubricApiRow {
    id: i64,
    course_id: i64,
    title: String,
    points_possible: f64,
    reusable: Option<bool>,
    public: Option<bool>,
    read_only: Option<bool>,
    free_form_criterion_comments: Option<bool>,
    hide_score_total: Option<bool>,
    rating_order: String,
    button_display: String,
}

/// The columns of the API shape, in one place.
pub const RUBRIC_API_COLUMNS: &str = "id, course_id, title, points_possible, reusable, \
     \"public\", read_only, free_form_criterion_comments, hide_score_total, \
     rating_order, button_display";

/// The columns of the API shape, QUALIFIED for a query that joins another
/// table (`id` is in both `rubrics` and `courses`).
pub const RUBRIC_API_COLUMNS_QUALIFIED: &str = "r.id, r.course_id, r.title, \
     r.points_possible, r.reusable, r.\"public\", r.read_only, \
     r.free_form_criterion_comments, r.hide_score_total, r.rating_order, \
     r.button_display";

/// The Canvas bodies of a list of rubric rows, with their criteria.
pub async fn rubrics_api_json_list(
    state: &AppState,
    rows: Vec<RubricApiRow>,
) -> Result<Vec<RubricApiJson>, ApiError> {
    let rubric_ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let criteria = load_criteria_for_rubrics(&state.db, &rubric_ids).await?;
    let empty: Vec<CriterionResponse> = Vec::new();
    Ok(rows
        .into_iter()
        .map(|row| {
            let row_criteria = criteria.get(&row.id).unwrap_or(&empty);
            rubric_api_json(row, row_criteria)
        })
        .collect())
}

/// Build Canvas' rubric body out of the row and the rubric's criteria.
pub fn rubric_api_json(row: RubricApiRow, criteria: &[CriterionResponse]) -> RubricApiJson {
    RubricApiJson {
        id: row.id,
        title: row.title,
        context_id: row.course_id,
        context_type: "Course".to_string(),
        points_possible: row.points_possible,
        reusable: row.reusable,
        public: row.public,
        read_only: row.read_only,
        free_form_criterion_comments: row.free_form_criterion_comments,
        hide_score_total: row.hide_score_total,
        data: if criteria.is_empty() {
            None
        } else {
            Some(criteria.iter().map(canvas_criterion).collect())
        },
        rating_order: row.rating_order,
        button_display: row.button_display,
    }
}

/// One criterion in Canvas' `data` shape.
fn canvas_criterion(criterion: &CriterionResponse) -> CanvasCriterion {
    CanvasCriterion {
        description: criterion.description.clone(),
        long_description: None,
        points: criterion.points,
        id: criterion.id.to_string(),
        criterion_use_range: false,
        generated: false,
        ratings: criterion
            .ratings
            .iter()
            .map(|rating| CanvasCriterionRating {
                description: rating.description.clone(),
                long_description: None,
                points: rating.points,
                criterion_id: criterion.id.to_string(),
                id: rating.id.to_string(),
            })
            .collect(),
    }
}

/// Rubric criterion record.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct RubricCriterion {
    pub id: i64,
    pub rubric_id: i64,
    pub description: String,
    pub points: f64,
    pub position: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Rubric rating record.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct RubricRating {
    pub id: i64,
    pub criterion_id: i64,
    pub description: String,
    pub points: f64,
    pub position: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Rubric assessment record.
///
/// Mirrors the Canvas `RubricAssessment` shape. `course_id`, `artifact_*`,
/// `assessment_type`, `user_id` and `comments` were added in migration 0048;
/// `submission_id` is optional because Canvas can assess a provisional grade
/// artifact directly.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct RubricAssessment {
    pub id: i64,
    pub rubric_id: i64,
    pub course_id: Option<i64>,
    pub rubric_association_id: Option<i64>,
    pub submission_id: Option<i64>,
    pub artifact_id: Option<i64>,
    pub artifact_type: Option<String>,
    pub assessment_type: String,
    pub user_id: Option<i64>,
    pub assessor_id: i64,
    pub score: Option<f64>,
    pub data: Option<serde_json::Value>,
    pub comments: Option<String>,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Canvas rubric association: ties a rubric to a polymorphic association
/// object (assignment or course) inside a course context.
///
/// Added by migration 0071; mirrors Canvas `RubricAssociation`.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct RubricAssociation {
    pub id: i64,
    pub rubric_id: i64,
    pub association_id: i64,
    pub association_type: String,
    pub context_id: i64,
    pub context_type: String,
    pub context_code: Option<String>,
    pub title: Option<String>,
    pub use_for_grading: bool,
    pub hide_score_total: bool,
    pub hide_points: bool,
    pub hide_outcome_results: bool,
    pub purpose: String,
    pub bookmarked: bool,
    pub url: Option<String>,
    pub summary_data: Option<serde_json::Value>,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Request types
// ---------------------------------------------------------------------------

/// Rating within a criterion.
#[derive(Debug, Deserialize)]
pub struct CreateRating {
    pub description: String,
    pub points: f64,
}

/// Criterion within a rubric creation request.
#[derive(Debug, Deserialize)]
pub struct CreateCriterion {
    pub description: String,
    pub points: f64,
    pub ratings: Option<Vec<CreateRating>>,
}

/// Request to create a rubric.
#[derive(Debug, Deserialize)]
pub struct CreateRubric {
    pub title: String,
    pub points_possible: Option<f64>,
    pub criteria: Vec<CreateCriterion>,
}

/// Request to update a rubric.
#[derive(Debug, Deserialize)]
pub struct UpdateRubric {
    pub title: Option<String>,
    pub points_possible: Option<f64>,
}

/// A single criterion assessment within an assessment data array.
#[derive(Debug, Deserialize, serde::Serialize)]
pub struct CriterionAssessment {
    pub criterion_id: i64,
    pub rating_id: Option<i64>,
    pub points: f64,
    #[serde(default)]
    pub comments: Option<String>,
}

/// Request to create a rubric assessment.
///
/// `submission_id` remains the primary association for this service; Canvas
/// artifact/assessment fields are accepted as optional complements.
#[derive(Debug, Deserialize)]
pub struct CreateAssessment {
    pub submission_id: Option<i64>,
    pub user_id: Option<i64>,
    pub artifact_id: Option<i64>,
    pub artifact_type: Option<String>,
    pub rubric_association_id: Option<i64>,
    pub assessment_type: Option<String>,
    pub score: Option<f64>,
    #[serde(default)]
    pub data: Vec<CriterionAssessment>,
    pub comments: Option<String>,
}

/// Request to update a rubric assessment (partial update).
#[derive(Debug, Deserialize)]
pub struct UpdateAssessment {
    pub score: Option<f64>,
    pub data: Option<Vec<CriterionAssessment>>,
    pub comments: Option<String>,
    pub assessment_type: Option<String>,
    pub workflow_state: Option<String>,
}

/// Canvas `rubric_association[...]` params for creating an association.
///
/// Only the documented Rubrics API arguments are modeled; `association_type`
/// accepts the Canvas class names `Assignment` and `Course` (account
/// associations are not reachable from a course-scoped route).
#[derive(Debug, Default, Deserialize)]
pub struct AssociationParams {
    pub rubric_id: Option<i64>,
    pub association_id: Option<i64>,
    pub association_type: Option<String>,
    pub title: Option<String>,
    pub use_for_grading: Option<bool>,
    pub hide_score_total: Option<bool>,
    pub hide_points: Option<bool>,
    pub hide_outcome_results: Option<bool>,
    pub purpose: Option<String>,
    pub bookmarked: Option<bool>,
    pub url: Option<String>,
}

/// Body of `POST /courses/{courseId}/rubric_associations` (Canvas nests the
/// documented arguments under the `rubric_association` key).
#[derive(Debug, Default, Deserialize)]
pub struct AssociationRequest {
    #[serde(default)]
    pub rubric_association: AssociationParams,
}

// ---------------------------------------------------------------------------
// Nested response types (criteria + ratings)
// ---------------------------------------------------------------------------

/// Rating in a nested rubric response.
#[derive(Debug, Clone, Serialize)]
pub struct RatingResponse {
    pub id: i64,
    pub description: String,
    pub points: f64,
    pub position: i32,
}

/// Criterion in a nested rubric response.
#[derive(Debug, Clone, Serialize)]
pub struct CriterionResponse {
    pub id: i64,
    pub description: String,
    pub points: f64,
    pub position: i32,
    pub ratings: Vec<RatingResponse>,
}

/// Full rubric response with nested criteria and ratings.
#[derive(Debug, Clone, Serialize)]
pub struct RubricResponse {
    pub id: i64,
    pub course_id: i64,
    pub title: String,
    pub points_possible: f64,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub criteria: Vec<CriterionResponse>,
}

/// Canvas association JSON: the association fields plus its assessments and
/// the rubric's total `association_count` (merged by
/// `RubricAssociationsController#update`).
#[derive(Debug, Serialize)]
pub struct RubricAssociationResponse {
    #[serde(flatten)]
    pub association: RubricAssociation,
    pub rubric_assessments: Vec<RubricAssessment>,
    /// Canvas assessment requests are not modeled in star-lms; the key is kept
    /// so Canvas-shaped clients see an empty collection instead of a missing one.
    pub assessment_requests: Vec<serde_json::Value>,
    pub association_count: i64,
}

// -----------------------------------------------------------------------------
// Canvas nested route aliases
// -----------------------------------------------------------------------------

/// Response of `POST /courses/{courseId}/rubrics/{rubricId}/associations`.
#[derive(Debug, Serialize)]
pub struct AssociationCreateResponse {
    pub rubric: RubricResponse,
    pub rubric_association: RubricAssociationResponse,
}

/// One course with the assignments using a rubric (Canvas `used_locations`).
///
/// Canvas serializes the course's `concluded?` method verbatim, so the JSON key
/// keeps its question mark (see `UsedLocationsModal` in the Canvas UI).
#[derive(Debug, Serialize)]
pub struct UsedLocationCourse {
    pub id: i64,
    pub name: String,
    #[serde(rename = "concluded?")]
    pub concluded: bool,
    pub assignments: Vec<UsedLocationAssignment>,
}

/// Assignment entry inside a `used_locations` course.
#[derive(Debug, Serialize)]
pub struct UsedLocationAssignment {
    pub id: i64,
    pub title: String,
}

/// Raw row for the `used_locations` join, grouped in Rust by course.
#[derive(Debug, sqlx::FromRow)]
struct UsedLocationRow {
    course_id: i64,
    course_name: String,
    concluded: bool,
    assignment_id: i64,
    assignment_title: String,
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

fn is_admin(auth: &AuthUser) -> bool {
    auth.role == "admin"
}

fn can_manage_rubrics(is_admin: bool, has_teacher_enrollment: bool) -> bool {
    is_admin || has_teacher_enrollment
}

async fn check_enrolled_or_admin(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }
    // Canvas' course membership check runs over `active_or_pending_by_date`
    // (`app/models/enrollment.rb:1438`); its `active` scope is
    // `workflow_state <> 'deleted'` (`app/models/enrollment.rb:293`), so a
    // concluded enrollment still counts as membership.
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND workflow_state <> 'deleted'
           LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

async fn check_teacher_or_admin(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }
    // Canvas grants the course-admin permissions through
    // `active_or_pending_by_date` (`app/models/enrollment.rb:1438`), which
    // does not list a completed enrollment.
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND role = 'teacher'
             AND workflow_state IN ('active', 'invited')
           LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(can_manage_rubrics(false, row.is_some()))
}

// ---------------------------------------------------------------------------
// Nested response builders
// ---------------------------------------------------------------------------

/// The criteria of one rubric, with their ratings, in Canvas' order.
pub async fn load_criteria(
    pool: &PgPool,
    rubric_id: i64,
) -> Result<Vec<CriterionResponse>, ApiError> {
    let criteria: Vec<RubricCriterion> = sqlx::query_as(
        r#"
        SELECT id, rubric_id, description, points, position, created_at, updated_at
        FROM rubric_criteria WHERE rubric_id = $1 ORDER BY position ASC
        "#,
    )
    .bind(rubric_id)
    .fetch_all(pool)
    .await?;

    let mut criteria_response = Vec::with_capacity(criteria.len());
    for criterion in criteria {
        let ratings: Vec<RubricRating> = sqlx::query_as(
            r#"
            SELECT id, criterion_id, description, points, position, created_at, updated_at
            FROM rubric_ratings WHERE criterion_id = $1 ORDER BY position ASC
            "#,
        )
        .bind(criterion.id)
        .fetch_all(pool)
        .await?;

        let ratings_response: Vec<RatingResponse> = ratings
            .into_iter()
            .map(|r| RatingResponse {
                id: r.id,
                description: r.description,
                points: r.points,
                position: r.position,
            })
            .collect();

        criteria_response.push(CriterionResponse {
            id: criterion.id,
            description: criterion.description,
            points: criterion.points,
            position: criterion.position,
            ratings: ratings_response,
        });
    }

    Ok(criteria_response)
}

/// The criteria of several rubrics, grouped by rubric id.
pub async fn load_criteria_for_rubrics(
    pool: &PgPool,
    rubric_ids: &[i64],
) -> Result<std::collections::HashMap<i64, Vec<CriterionResponse>>, ApiError> {
    let mut grouped: std::collections::HashMap<i64, Vec<CriterionResponse>> =
        std::collections::HashMap::new();
    for rubric_id in rubric_ids {
        grouped.insert(*rubric_id, load_criteria(pool, *rubric_id).await?);
    }
    Ok(grouped)
}

/// Fetch full rubric with all criteria and ratings nested.
async fn fetch_rubric_with_nested(
    pool: &PgPool,
    rubric_id: i64,
) -> Result<Option<RubricResponse>, ApiError> {
    let rubric: Option<Rubric> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, points_possible, workflow_state, created_at, updated_at
        FROM rubrics WHERE id = $1
        "#,
    )
    .bind(rubric_id)
    .fetch_optional(pool)
    .await?;

    let Some(rubric) = rubric else {
        return Ok(None);
    };

    let criteria_response = load_criteria(pool, rubric_id).await?;

    Ok(Some(RubricResponse {
        id: rubric.id,
        course_id: rubric.course_id,
        title: rubric.title,
        points_possible: rubric.points_possible,
        workflow_state: rubric.workflow_state,
        created_at: rubric.created_at,
        updated_at: rubric.updated_at,
        criteria: criteria_response,
    }))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// POST /courses/{courseId}/rubrics  → 201
async fn create_rubric(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateRubric>,
) -> Result<(StatusCode, Json<RubricResponse>), ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    if payload.title.trim().is_empty() {
        return Err(ApiError::Validation("title is required".into()));
    }

    let points_possible = payload.points_possible.unwrap_or(0.0);

    let rubric: Rubric = sqlx::query_as(
        r#"
        INSERT INTO rubrics (course_id, title, points_possible)
        VALUES ($1, $2, $3)
        RETURNING id, course_id, title, points_possible, workflow_state, created_at, updated_at
        "#,
    )
    .bind(course_id)
    .bind(&payload.title)
    .bind(points_possible)
    .fetch_one(&state.db)
    .await?;

    let mut criteria_response = Vec::new();
    for (position, criterion) in payload.criteria.iter().enumerate() {
        let criterion_row: RubricCriterion = sqlx::query_as(
            r#"
            INSERT INTO rubric_criteria (rubric_id, description, points, position)
            VALUES ($1, $2, $3, $4)
            RETURNING id, rubric_id, description, points, position, created_at, updated_at
            "#,
        )
        .bind(rubric.id)
        .bind(&criterion.description)
        .bind(criterion.points)
        .bind(position as i32)
        .fetch_one(&state.db)
        .await?;

        let mut ratings_response = Vec::new();
        if let Some(ref ratings) = criterion.ratings {
            for (rating_pos, rating) in ratings.iter().enumerate() {
                let rating_row: RubricRating = sqlx::query_as(
                    r#"
                    INSERT INTO rubric_ratings (criterion_id, description, points, position)
                    VALUES ($1, $2, $3, $4)
                    RETURNING id, criterion_id, description, points, position, created_at, updated_at
                    "#,
                )
                .bind(criterion_row.id)
                .bind(&rating.description)
                .bind(rating.points)
                .bind(rating_pos as i32)
                .fetch_one(&state.db)
                .await?;

                ratings_response.push(RatingResponse {
                    id: rating_row.id,
                    description: rating_row.description,
                    points: rating_row.points,
                    position: rating_row.position,
                });
            }
        }

        criteria_response.push(CriterionResponse {
            id: criterion_row.id,
            description: criterion_row.description,
            points: criterion_row.points,
            position: criterion_row.position,
            ratings: ratings_response,
        });
    }

    let response = RubricResponse {
        id: rubric.id,
        course_id: rubric.course_id,
        title: rubric.title,
        points_possible: rubric.points_possible,
        workflow_state: rubric.workflow_state,
        created_at: rubric.created_at,
        updated_at: rubric.updated_at,
        criteria: criteria_response,
    };

    Ok((StatusCode::CREATED, Json(response)))
}

/// GET /courses/{courseId}/rubrics  → 200
/// Canvas requires manage_rubrics permission to list rubrics; students cannot
/// enumerate the course rubric catalog through this endpoint.
async fn list_course_rubrics(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<RubricApiJson>>, ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas answers the rubrics of the CONTEXT
    // (`@context.rubrics.active`,
    // `canvas-src/app/controllers/rubrics_api_controller.rb:280`) through
    // `rubric_json` (`canvas-src/lib/api/v1/rubric.rb:49-56`).
    let rows: Vec<RubricApiRow> = sqlx::query_as(&format!(
        r#"
        SELECT {RUBRIC_API_COLUMNS} FROM rubrics
        WHERE course_id = $1 AND workflow_state != 'deleted'
        ORDER BY created_at ASC
        "#
    ))
    .bind(course_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(rubrics_api_json_list(&state, rows).await?))
}

/// GET /rubrics/{id}  → 200
///
/// Canvas answers `rubric_json(rubric, @current_user, session, ...)`
/// (`canvas-src/app/controllers/rubrics_api_controller.rb:303`), and the
/// fields are `API_ALLOWED_RUBRIC_OUTPUT_FIELDS`
/// (`canvas-src/lib/api/v1/rubric.rb:27-43`). The criteria ride in `data`;
/// the `criteria` key only appears when the request asks for
/// `style=full` (`canvas-src/lib/api/v1/rubric.rb:52`).
async fn get_rubric(
    State(state): State<AppState>,
    Path(rubric_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<RubricApiJson>, ApiError> {
    let row: Option<RubricApiRow> = sqlx::query_as(&format!(
        "SELECT {RUBRIC_API_COLUMNS} FROM rubrics WHERE id = $1"
    ))
    .bind(rubric_id)
    .fetch_optional(&state.db)
    .await?;

    let Some(row) = row else {
        return Err(ApiError::NotFound);
    };

    if !check_teacher_or_admin(&state.db, auth.id, row.course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let criteria = load_criteria(&state.db, rubric_id).await?;
    Ok(Json(rubric_api_json(row, &criteria)))
}

/// PUT /rubrics/{id}  → 200
async fn update_rubric(
    State(state): State<AppState>,
    Path(rubric_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<UpdateRubric>,
) -> Result<Json<RubricResponse>, ApiError> {
    let existing: (i64,) = sqlx::query_as(r#"SELECT course_id FROM rubrics WHERE id = $1"#)
        .bind(rubric_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;

    if !check_teacher_or_admin(&state.db, auth.id, existing.0, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Fetch current values for partial updates
    let current: Rubric = sqlx::query_as(
        r#"
        SELECT id, course_id, title, points_possible, workflow_state, created_at, updated_at
        FROM rubrics WHERE id = $1
        "#,
    )
    .bind(rubric_id)
    .fetch_one(&state.db)
    .await?;

    let title = payload.title.unwrap_or(current.title);
    let points_possible = payload.points_possible.unwrap_or(current.points_possible);

    let updated: Rubric = sqlx::query_as(
        r#"
        UPDATE rubrics
        SET title = $2, points_possible = $3, updated_at = now()
        WHERE id = $1
        RETURNING id, course_id, title, points_possible, workflow_state, created_at, updated_at
        "#,
    )
    .bind(rubric_id)
    .bind(&title)
    .bind(points_possible)
    .fetch_one(&state.db)
    .await?;

    // Re-fetch with nested criteria/ratings for response
    let response = fetch_rubric_with_nested(&state.db, rubric_id)
        .await?
        .unwrap_or(RubricResponse {
            id: updated.id,
            course_id: updated.course_id,
            title: updated.title,
            points_possible: updated.points_possible,
            workflow_state: updated.workflow_state,
            created_at: updated.created_at,
            updated_at: updated.updated_at,
            criteria: vec![],
        });

    Ok(Json(response))
}

/// DELETE /rubrics/{id}  → 204 (soft-delete)
async fn delete_rubric(
    State(state): State<AppState>,
    Path(rubric_id): Path<i64>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    let row: Option<(i64,)> = sqlx::query_as(r#"SELECT course_id FROM rubrics WHERE id = $1"#)
        .bind(rubric_id)
        .fetch_optional(&state.db)
        .await?;

    let (course_id,) = row.ok_or(ApiError::NotFound)?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let result = sqlx::query(
        r#"UPDATE rubrics SET workflow_state = 'deleted', updated_at = now() WHERE id = $1"#,
    )
    .bind(rubric_id)
    .execute(&state.db)
    .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }

    Ok(StatusCode::NO_CONTENT)
}

/// Column list for single-table rubric assessment queries. `pub(crate)`: the
/// UI loader module (ui.rs) selects the same shape.
pub(crate) const ASSESSMENT_COLUMNS: &str =
    "id, rubric_id, course_id, rubric_association_id, submission_id, \
     artifact_id, artifact_type, assessment_type, user_id, assessor_id, score, data, comments, \
     workflow_state, created_at, updated_at";

/// Canvas only accepts these three rubric assessment types.
const VALID_ASSESSMENT_TYPES: [&str; 3] = ["grading", "peer_review", "provisional_grade"];

fn is_valid_assessment_type(value: &str) -> bool {
    VALID_ASSESSMENT_TYPES.contains(&value)
}

/// Canvas rubric assessment update/delete policy: course managers and the
/// assessor who recorded the assessment.
fn can_modify_assessment(is_admin: bool, is_teacher: bool, is_assessor: bool) -> bool {
    is_admin || is_teacher || is_assessor
}

/// Fetch one assessment by id, or `None` when it does not exist.
async fn fetch_assessment(
    pool: &PgPool,
    assessment_id: i64,
) -> Result<Option<RubricAssessment>, ApiError> {
    let sql = format!("SELECT {ASSESSMENT_COLUMNS} FROM rubric_assessments WHERE id = $1");
    Ok(sqlx::query_as::<_, RubricAssessment>(&sql)
        .bind(assessment_id)
        .fetch_optional(pool)
        .await?)
}

/// Returns `(course_id, owner user_id)` for a submission, following the
/// submission → assignment → course chain.
async fn submission_context(
    pool: &PgPool,
    submission_id: i64,
) -> Result<Option<(i64, i64)>, ApiError> {
    Ok(sqlx::query_as(
        r#"
        SELECT a.course_id, s.user_id
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        WHERE s.id = $1
        "#,
    )
    .bind(submission_id)
    .fetch_optional(pool)
    .await?)
}

/// Whether `auth` may manage rubrics in `course_id`. A course-less legacy
/// assessment is only manageable by admins.
async fn caller_manages_course(
    pool: &PgPool,
    auth: &AuthUser,
    course_id: Option<i64>,
) -> Result<bool, ApiError> {
    match course_id {
        Some(cid) => check_teacher_or_admin(pool, auth.id, cid, auth).await,
        None => Ok(is_admin(auth)),
    }
}

/// Shared assessment insert used by the flat and course-scoped create routes.
async fn insert_assessment(
    pool: &PgPool,
    course_id: i64,
    rubric_id: i64,
    assessor_id: i64,
    payload: CreateAssessment,
) -> Result<RubricAssessment, ApiError> {
    let CreateAssessment {
        submission_id,
        user_id,
        artifact_id,
        artifact_type,
        rubric_association_id,
        assessment_type,
        score,
        data,
        comments,
    } = payload;

    let assessment_type = assessment_type.unwrap_or_else(|| "grading".to_string());
    if !is_valid_assessment_type(&assessment_type) {
        return Err(ApiError::Validation(
            "assessment_type must be grading, peer_review, or provisional_grade".into(),
        ));
    }

    if submission_id.is_none() && artifact_id.is_none() {
        return Err(ApiError::Validation(
            "submission_id or artifact_id is required".into(),
        ));
    }

    let mut sub_id = submission_id;
    let mut assessed_id = user_id;
    let mut artifact = artifact_id;
    let mut artifact_kind = artifact_type;

    // Resolve a Canvas "Submission" artifact (and its assessed user) through
    // the submissions table, validating the rubric's course.
    let referenced_submission = sub_id.or_else(|| {
        if artifact_kind.as_deref() == Some("Submission") {
            artifact
        } else {
            None
        }
    });
    if let Some(candidate_id) = referenced_submission {
        let (sub_course_id, owner_id) = submission_context(pool, candidate_id)
            .await?
            .ok_or(ApiError::NotFound)?;
        if sub_course_id != course_id {
            return Err(ApiError::BadRequest(
                "submission does not belong to this rubric's course".into(),
            ));
        }
        sub_id = Some(candidate_id);
        assessed_id = assessed_id.or(Some(owner_id));
        artifact = artifact.or(Some(candidate_id));
        artifact_kind = artifact_kind.or_else(|| Some("Submission".to_string()));
    }

    let data_json = serde_json::to_value(&data).unwrap_or(serde_json::Value::Null);
    let sql = format!(
        "INSERT INTO rubric_assessments (course_id, rubric_id, rubric_association_id, \
         submission_id, artifact_id, artifact_type, assessment_type, user_id, assessor_id, \
         score, data, comments) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
         RETURNING {ASSESSMENT_COLUMNS}"
    );

    Ok(sqlx::query_as::<_, RubricAssessment>(&sql)
        .bind(course_id)
        .bind(rubric_id)
        .bind(rubric_association_id)
        .bind(sub_id)
        .bind(artifact)
        .bind(artifact_kind)
        .bind(assessment_type)
        .bind(assessed_id)
        .bind(assessor_id)
        .bind(score)
        .bind(data_json)
        .bind(comments)
        .fetch_one(pool)
        .await?)
}

/// Fetch the active association row scoped to a course.
///
/// Canvas `RubricAssessmentsController` resolves
/// `@context.rubric_associations.find(params[:rubric_association_id])`, so a
/// missing, cross-course, or soft-deleted association is a 404.
async fn course_association(
    pool: &PgPool,
    course_id: i64,
    association_id: i64,
) -> Result<(i64, i64), ApiError> {
    let row: Option<(i64, i64)> = sqlx::query_as(
        r#"SELECT id, rubric_id FROM rubric_associations
           WHERE id = $1 AND context_id = $2 AND workflow_state <> 'deleted'"#,
    )
    .bind(association_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    row.ok_or(ApiError::NotFound)
}

/// POST /courses/{courseId}/rubric_associations/{rubric_association_id}/rubric_assessments  → 201
///
/// Canvas `RubricAssessmentsController#create` keys the assessment on the
/// rubric association; the rubric is reached through it.
async fn create_association_assessment(
    State(state): State<AppState>,
    Path((course_id, association_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<CreateAssessment>,
) -> Result<(StatusCode, Json<RubricAssessment>), ApiError> {
    let (_, rubric_id) = course_association(&state.db, course_id, association_id).await?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let assessment = insert_assessment(&state.db, course_id, rubric_id, auth.id, payload).await?;
    Ok((StatusCode::CREATED, Json(assessment)))
}

/// PUT /courses/{courseId}/rubric_associations/{rubric_association_id}/rubric_assessments/{id}  → 200
async fn update_association_rubric_assessment(
    State(state): State<AppState>,
    Path((course_id, association_id, assessment_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateAssessment>,
) -> Result<Json<RubricAssessment>, ApiError> {
    let (_, rubric_id) = course_association(&state.db, course_id, association_id).await?;

    let assessment = fetch_assessment(&state.db, assessment_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if assessment.rubric_id != rubric_id {
        return Err(ApiError::NotFound);
    }

    let is_teacher = caller_manages_course(&state.db, &auth, Some(course_id)).await?;
    if !can_modify_assessment(
        is_admin(&auth),
        is_teacher,
        assessment.assessor_id == auth.id,
    ) {
        return Err(ApiError::Forbidden);
    }

    Ok(Json(
        apply_assessment_update(&state.db, assessment_id, payload).await?,
    ))
}

/// DELETE /courses/{courseId}/rubric_associations/{rubric_association_id}/rubric_assessments/{id}  → 200
///
/// Mirrors Canvas `RubricAssessmentsController#destroy`, which removes the row
/// and renders the assessment JSON rather than returning 204.
async fn delete_association_rubric_assessment(
    State(state): State<AppState>,
    Path((course_id, association_id, assessment_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<RubricAssessment>, ApiError> {
    let (_, rubric_id) = course_association(&state.db, course_id, association_id).await?;

    let assessment = fetch_assessment(&state.db, assessment_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if assessment.rubric_id != rubric_id {
        return Err(ApiError::NotFound);
    }

    let is_teacher = caller_manages_course(&state.db, &auth, Some(course_id)).await?;
    if !can_modify_assessment(
        is_admin(&auth),
        is_teacher,
        assessment.assessor_id == auth.id,
    ) {
        return Err(ApiError::Forbidden);
    }

    let sql =
        format!("DELETE FROM rubric_assessments WHERE id = $1 RETURNING {ASSESSMENT_COLUMNS}");
    let deleted = sqlx::query_as::<_, RubricAssessment>(&sql)
        .bind(assessment_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;

    Ok(Json(deleted))
}

/// Shared partial-UPDATE for assessment writes (Canvas `#update` semantics).
async fn apply_assessment_update(
    db: &PgPool,
    assessment_id: i64,
    payload: UpdateAssessment,
) -> Result<RubricAssessment, ApiError> {
    if payload
        .assessment_type
        .as_deref()
        .is_some_and(|assessment_type| !is_valid_assessment_type(assessment_type))
    {
        return Err(ApiError::Validation(
            "assessment_type must be grading, peer_review, or provisional_grade".into(),
        ));
    }
    if payload
        .workflow_state
        .as_deref()
        .is_some_and(|workflow_state| !matches!(workflow_state, "active" | "deleted"))
    {
        return Err(ApiError::Validation(
            "workflow_state must be active or deleted".into(),
        ));
    }

    let data_json = payload
        .data
        .as_ref()
        .map(|data| serde_json::to_value(data).unwrap_or(serde_json::Value::Null));
    let sql = format!(
        "UPDATE rubric_assessments SET score = COALESCE($2, score), data = COALESCE($3, data), \
         comments = COALESCE($4, comments), assessment_type = COALESCE($5, assessment_type), \
         workflow_state = COALESCE($6, workflow_state), updated_at = now() \
         WHERE id = $1 RETURNING {ASSESSMENT_COLUMNS}"
    );

    let updated = sqlx::query_as::<_, RubricAssessment>(&sql)
        .bind(assessment_id)
        .bind(payload.score)
        .bind(data_json)
        .bind(payload.comments)
        .bind(payload.assessment_type)
        .bind(payload.workflow_state)
        .fetch_optional(db)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(updated)
}

// ---------------------------------------------------------------------------
// Rubric associations (Canvas RubricAssociationsController parity)
// ---------------------------------------------------------------------------

/// Column list for rubric association queries.
const ASSOCIATION_COLUMNS: &str = "id, rubric_id, association_id, association_type, context_id, \
     context_type, context_code, title, use_for_grading, hide_score_total, hide_points, \
     hide_outcome_results, purpose, bookmarked, url, summary_data, workflow_state, created_at, \
     updated_at";

/// Canvas only supports grading and bookmark association purposes.
const VALID_ASSOCIATION_PURPOSES: [&str; 2] = ["grading", "bookmark"];

fn is_valid_association_purpose(value: &str) -> bool {
    VALID_ASSOCIATION_PURPOSES.contains(&value)
}

/// Whether an association type is reachable from a course-scoped route.
/// Canvas also allows `Account` associations, but those live in account
/// contexts; a course-scoped association only accepts assignments and the
/// course itself.
fn is_supported_association_type(value: &str) -> bool {
    matches!(value, "Assignment" | "Course")
}

/// Resolve the association object's display title (`update_values` in Canvas
/// falls back to the object's title, then its name) and validate that the
/// object belongs to `course_id`.
async fn association_object_title(
    pool: &PgPool,
    course_id: i64,
    association_type: &str,
    association_id: i64,
) -> Result<String, ApiError> {
    match association_type {
        "Assignment" => {
            let row: Option<(String,)> =
                sqlx::query_as("SELECT title FROM assignments WHERE id = $1 AND course_id = $2")
                    .bind(association_id)
                    .bind(course_id)
                    .fetch_optional(pool)
                    .await?;
            Ok(row.ok_or(ApiError::NotFound)?.0)
        }
        "Course" => {
            if association_id != course_id {
                return Err(ApiError::NotFound);
            }
            let row: Option<(String,)> = sqlx::query_as("SELECT name FROM courses WHERE id = $1")
                .bind(association_id)
                .fetch_optional(pool)
                .await?;
            Ok(row.ok_or(ApiError::NotFound)?.0)
        }
        other => Err(ApiError::BadRequest(format!(
            "association_type must be Assignment or Course, got {other}"
        ))),
    }
}

/// Maintain the rubric counters Canvas keeps in `Rubric#update_association_count`:
/// `association_count` counts active associations and `read_only` flips once
/// more than one active grading association shares the rubric.
async fn refresh_rubric_association_counts(pool: &PgPool, rubric_id: i64) -> Result<(), ApiError> {
    sqlx::query(
        r#"
        UPDATE rubrics
        SET association_count = (
                SELECT COUNT(*)::int FROM rubric_associations
                WHERE rubric_id = $1 AND workflow_state <> 'deleted'
            ),
            read_only = (
                SELECT COUNT(*) FROM rubric_associations
                WHERE rubric_id = $1 AND purpose = 'grading' AND workflow_state <> 'deleted'
            ) > 1,
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(rubric_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Assessments recorded against one association (Canvas includes them in the
/// association JSON).
async fn assessments_for_association(
    pool: &PgPool,
    association_id: i64,
) -> Result<Vec<RubricAssessment>, ApiError> {
    let sql = format!(
        "SELECT {ASSESSMENT_COLUMNS} FROM rubric_assessments \
         WHERE rubric_association_id = $1 ORDER BY created_at ASC"
    );
    Ok(sqlx::query_as::<_, RubricAssessment>(&sql)
        .bind(association_id)
        .fetch_all(pool)
        .await?)
}

/// Create or update a rubric association following Canvas
/// `RubricAssociation.generate` / `associate_with`:
///
/// - `purpose = grading` reuses (and re-points) the single grading
///   association for the association object.
/// - `purpose = bookmark` always inserts a new association.
/// - `hide_points` wins over `use_for_grading` / `hide_score_total`.
/// - `bookmarked` defaults to true (Canvas sets it when nil).
async fn upsert_course_association(
    pool: &PgPool,
    course_id: i64,
    rubric_id: i64,
    payload: AssociationRequest,
) -> Result<AssociationCreateResponse, ApiError> {
    let params = payload.rubric_association;

    let association_type = params
        .association_type
        .ok_or_else(|| ApiError::BadRequest("association_type is required".into()))?;
    if !is_supported_association_type(&association_type) {
        return Err(ApiError::BadRequest(
            "association_type must be Assignment or Course".into(),
        ));
    }
    let association_id = params
        .association_id
        .ok_or_else(|| ApiError::BadRequest("association_id is required".into()))?;

    let purpose = params.purpose.unwrap_or_else(|| "grading".to_string());
    if !is_valid_association_purpose(&purpose) {
        return Err(ApiError::Validation(
            "purpose must be grading or bookmark".into(),
        ));
    }

    let default_title =
        association_object_title(pool, course_id, &association_type, association_id).await?;
    let title = params.title.unwrap_or(default_title);

    let hide_points = params.hide_points.unwrap_or(false);
    let use_for_grading = if hide_points {
        false
    } else {
        params.use_for_grading.unwrap_or(false)
    };
    let hide_score_total = if hide_points {
        false
    } else {
        params.hide_score_total.unwrap_or(false)
    };
    let hide_outcome_results = params.hide_outcome_results.unwrap_or(false);
    let bookmarked = params.bookmarked.unwrap_or(true) || purpose == "bookmark";
    let context_code = format!("course_{course_id}");

    // Canvas keeps a single active grading association per association object.
    let existing_grading: Option<(i64, i64)> = if purpose == "grading" {
        sqlx::query_as(
            r#"
            SELECT id, rubric_id FROM rubric_associations
            WHERE association_type = $1 AND association_id = $2
              AND purpose = 'grading' AND workflow_state <> 'deleted'
            ORDER BY id ASC
            LIMIT 1
            "#,
        )
        .bind(&association_type)
        .bind(association_id)
        .fetch_optional(pool)
        .await?
    } else {
        None
    };

    let association: RubricAssociation =
        if let Some((existing_id, previous_rubric_id)) = existing_grading {
            let sql = format!(
                "UPDATE rubric_associations SET rubric_id = $2, association_type = $3, \
                 association_id = $4, context_id = $5, context_type = 'Course', \
                 context_code = $6, title = $7, use_for_grading = $8, hide_score_total = $9, \
                 hide_points = $10, hide_outcome_results = $11, purpose = $12, bookmarked = $13, \
                 url = COALESCE($14, url), updated_at = now() \
                 WHERE id = $1 RETURNING {ASSOCIATION_COLUMNS}"
            );
            let updated = sqlx::query_as::<_, RubricAssociation>(&sql)
                .bind(existing_id)
                .bind(rubric_id)
                .bind(&association_type)
                .bind(association_id)
                .bind(course_id)
                .bind(&context_code)
                .bind(&title)
                .bind(use_for_grading)
                .bind(hide_score_total)
                .bind(hide_points)
                .bind(hide_outcome_results)
                .bind(&purpose)
                .bind(bookmarked)
                .bind(params.url)
                .fetch_one(pool)
                .await?;

            if previous_rubric_id != rubric_id {
                refresh_rubric_association_counts(pool, previous_rubric_id).await?;
            }
            updated
        } else {
            let sql = format!(
                "INSERT INTO rubric_associations (rubric_id, association_id, association_type, \
                 context_id, context_type, context_code, title, use_for_grading, \
                 hide_score_total, hide_points, hide_outcome_results, purpose, bookmarked, url) \
                 VALUES ($1, $2, $3, $4, 'Course', $5, $6, $7, $8, $9, $10, $11, $12, $13) \
                 RETURNING {ASSOCIATION_COLUMNS}"
            );
            sqlx::query_as::<_, RubricAssociation>(&sql)
                .bind(rubric_id)
                .bind(association_id)
                .bind(&association_type)
                .bind(course_id)
                .bind(&context_code)
                .bind(&title)
                .bind(use_for_grading)
                .bind(hide_score_total)
                .bind(hide_points)
                .bind(hide_outcome_results)
                .bind(&purpose)
                .bind(bookmarked)
                .bind(params.url)
                .fetch_one(pool)
                .await?
        };

    refresh_rubric_association_counts(pool, rubric_id).await?;

    let rubric = fetch_rubric_with_nested(pool, rubric_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let rubric_assessments = assessments_for_association(pool, association.id).await?;
    let association_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM rubric_associations \
         WHERE rubric_id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(rubric_id)
    .fetch_one(pool)
    .await?;

    Ok(AssociationCreateResponse {
        rubric,
        rubric_association: RubricAssociationResponse {
            association,
            rubric_assessments,
            assessment_requests: Vec::new(),
            association_count,
        },
    })
}

/// GET /courses/{courseId}/rubrics/{rubricId}/used_locations  → 200
///
/// Canvas `RubricsApiController#used_locations`: the active assignment
/// associations grouped by course, ordered by course name then assignment
/// title.
async fn list_used_locations(
    State(state): State<AppState>,
    Path((course_id, rubric_id)): Path<(i64, i64)>,
    RawQuery(raw): RawQuery,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    // Canvas checks `manage_rubrics` on the course *before* it looks the
    // rubric up (`app/controllers/rubrics_api_controller.rb:293`), so a
    // caller without the right gets 403 even for a missing rubric.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    verify_rubric_course(&state.db, course_id, rubric_id).await?;

    let rows: Vec<UsedLocationRow> = sqlx::query_as(
        r#"
        SELECT c.id AS course_id,
               c.name AS course_name,
               (c.workflow_state = 'completed'
                OR (c.end_at IS NOT NULL AND c.end_at < now())) AS concluded,
               a.id AS assignment_id,
               a.title AS assignment_title
        FROM assignments a
        JOIN rubric_associations ra
          ON ra.association_id = a.id
         AND ra.association_type = 'Assignment'
         AND ra.workflow_state <> 'deleted'
        JOIN courses c ON c.id = a.course_id
        WHERE ra.rubric_id = $1
          AND c.workflow_state <> 'deleted'
        ORDER BY c.name ASC, c.id ASC, a.title ASC
        "#,
    )
    .bind(rubric_id)
    .fetch_all(&state.db)
    .await?;

    let mut locations: Vec<UsedLocationCourse> = Vec::new();
    for row in rows {
        let assignment = UsedLocationAssignment {
            id: row.assignment_id,
            title: row.assignment_title,
        };
        match locations.last_mut() {
            Some(course) if course.id == row.course_id => course.assignments.push(assignment),
            _ => locations.push(UsedLocationCourse {
                id: row.course_id,
                name: row.course_name,
                concluded: row.concluded,
                assignments: vec![assignment],
            }),
        }
    }

    Ok((
        StatusCode::OK,
        [(
            header::LINK,
            used_locations_link_header(
                &format!("/api/v1/courses/{course_id}/rubrics/{rubric_id}/used_locations"),
                raw.as_deref(),
            ),
        )],
        Json(locations),
    )
        .into_response())
}

/// Canvas' `Link` header for the rubric used locations.
///
/// Canvas paginates the used locations with
/// `Api.paginate(scope, self, rubric_used_locations_pagination_url(rubric),
/// per_page: 100)` (`canvas-src/app/controllers/rubrics_api_controller.rb:512-517`),
/// and that URL is a PATH helper
/// (`canvas-src/lib/api/v1/rubric.rb:66-75`) — so the link carries
/// `include_host=true` and NO host, the page size is 100, and the relations
/// come out in `PAGINATION_PARAMS` order (`canvas-src/lib/api.rb:509`):
/// current, next, prev, first, last.
fn used_locations_link_header(path: &str, raw_query: Option<&str>) -> String {
    let params = parse_query_params(raw_query);
    let page = params
        .get("page")
        .cloned()
        .unwrap_or_else(|| "1".to_string());
    let per_page = params
        .get("per_page")
        .and_then(|value| value.parse::<u32>().ok())
        .map(|value| value.clamp(1, 100))
        .unwrap_or(100);
    let url = format!("{path}?include_host=true&page={page}&per_page={per_page}");

    let mut links: Vec<String> = vec![format!("<{url}>; rel=\"current\"")];
    if let Ok(number) = page.parse::<u32>() {
        if number > 1 {
            let previous = format!(
                "{path}?include_host=true&page={}&per_page={per_page}",
                number - 1
            );
            links.push(format!("<{previous}>; rel=\"prev\""));
        }
    }
    let first = format!("{path}?include_host=true&page=1&per_page={per_page}");
    links.push(format!("<{first}>; rel=\"first\""));
    links.push(format!("<{url}>; rel=\"last\""));
    links.join(",")
}

/// The query parameters of a request, as a map.
fn parse_query_params(raw_query: Option<&str>) -> std::collections::HashMap<String, String> {
    let mut params = std::collections::HashMap::new();
    for pair in raw_query.unwrap_or_default().split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };
        params.insert(key.to_string(), value.to_string());
    }
    params
}

/// POST /courses/{courseId}/rubric_associations  → 200
///
/// Canvas `RubricAssociationsController#create` delegates to `#update`: the
/// rubric arrives as `rubric_association[rubric_id]` in the body and renders
/// `{ rubric, rubric_association }` with a 200.
async fn create_rubric_association(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<AssociationRequest>,
) -> Result<Json<AssociationCreateResponse>, ApiError> {
    let rubric_id = payload
        .rubric_association
        .rubric_id
        .ok_or_else(|| ApiError::BadRequest("rubric_association.rubric_id is required".into()))?;
    // Canvas resolves `Rubric.find(rubric_id)` before the permission check,
    // so a missing (or cross-course) rubric is a 404 even for a caller who
    // could not manage the course anyway.
    verify_rubric_course(&state.db, course_id, rubric_id).await?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let response = upsert_course_association(&state.db, course_id, rubric_id, payload).await?;
    Ok(Json(response))
}

/// PUT /courses/{courseId}/rubric_associations/{id}  → 200
///
/// Canvas `RubricAssociationsController#update`: partial update of the
/// association by id, rendering the same `{ rubric, rubric_association }`
/// body as `#create`. Re-pointing to a rubric from another course is a 404
/// (the star rubric stays course-scoped).
async fn update_rubric_association(
    State(state): State<AppState>,
    Path((course_id, association_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<AssociationRequest>,
) -> Result<Json<AssociationCreateResponse>, ApiError> {
    let existing: Option<(i64, i64, String)> = sqlx::query_as(
        "SELECT id, rubric_id, workflow_state FROM rubric_associations \
         WHERE id = $1 AND context_id = $2",
    )
    .bind(association_id)
    .bind(course_id)
    .fetch_optional(&state.db)
    .await?;
    let (_, previous_rubric_id, workflow_state) = existing.ok_or(ApiError::NotFound)?;
    if workflow_state == "deleted" {
        return Err(ApiError::NotFound);
    }

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let params = payload.rubric_association;

    // Optional re-point to another rubric of the same course.
    let rubric_id = if let Some(new_rubric_id) = params.rubric_id {
        if new_rubric_id != previous_rubric_id {
            verify_rubric_course(&state.db, course_id, new_rubric_id).await?;
        }
        new_rubric_id
    } else {
        previous_rubric_id
    };

    if let Some(purpose) = params.purpose.as_deref() {
        if !is_valid_association_purpose(purpose) {
            return Err(ApiError::Validation(
                "purpose must be grading or bookmark".into(),
            ));
        }
    }
    if let Some(association_type) = params.association_type.as_deref() {
        if !is_supported_association_type(association_type) {
            return Err(ApiError::BadRequest(
                "association_type must be Assignment or Course".into(),
            ));
        }
    }
    let hide_points = params.hide_points.unwrap_or(false);
    if hide_points {
        // Canvas makes the hide_points display mode mutually exclusive with
        // the grading/score-total toggles (see RubricAssociationsController).
        if params.use_for_grading.unwrap_or(false) || params.hide_score_total.unwrap_or(false) {
            return Err(ApiError::BadRequest(
                "hide_points cannot be combined with use_for_grading or hide_score_total".into(),
            ));
        }
    }

    let sql = format!(
        "UPDATE rubric_associations SET rubric_id = $2, title = COALESCE($3, title), \
         use_for_grading = COALESCE($4, use_for_grading), \
         hide_score_total = COALESCE($5, hide_score_total), \
         hide_points = COALESCE($6, hide_points), \
         hide_outcome_results = COALESCE($7, hide_outcome_results), \
         purpose = COALESCE($8, purpose), bookmarked = COALESCE($9, bookmarked), \
         url = COALESCE($10, url), updated_at = now() \
         WHERE id = $1 RETURNING {ASSOCIATION_COLUMNS}"
    );
    let association = sqlx::query_as::<_, RubricAssociation>(&sql)
        .bind(association_id)
        .bind(rubric_id)
        .bind(&params.title)
        .bind(params.use_for_grading)
        .bind(params.hide_score_total)
        .bind(params.hide_points)
        .bind(params.hide_outcome_results)
        .bind(&params.purpose)
        .bind(params.bookmarked)
        .bind(&params.url)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;

    if previous_rubric_id != rubric_id {
        refresh_rubric_association_counts(&state.db, previous_rubric_id).await?;
    }
    refresh_rubric_association_counts(&state.db, rubric_id).await?;

    let rubric = fetch_rubric_with_nested(&state.db, rubric_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let rubric_assessments = assessments_for_association(&state.db, association.id).await?;
    let association_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM rubric_associations \
         WHERE rubric_id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(rubric_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(AssociationCreateResponse {
        rubric,
        rubric_association: RubricAssociationResponse {
            association,
            rubric_assessments,
            assessment_requests: Vec::new(),
            association_count,
        },
    }))
}

/// DELETE /courses/{courseId}/rubric_associations/{id}  → 200 with the
/// soft-deleted association.
///
/// Mirrors Canvas `RubricAssociationsController#destroy`: the row is
/// soft-deleted (Canvas::SoftDeletable), the rubric counters are refreshed,
/// and the association JSON is rendered rather than a 204.
async fn delete_course_rubric_association(
    State(state): State<AppState>,
    Path((course_id, association_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<RubricAssociation>, ApiError> {
    let existing: Option<(i64, i64, String)> = sqlx::query_as(
        "SELECT context_id, rubric_id, workflow_state FROM rubric_associations WHERE id = $1",
    )
    .bind(association_id)
    .fetch_optional(&state.db)
    .await?;
    let (context_id, rubric_id, workflow_state) = existing.ok_or(ApiError::NotFound)?;

    // Canvas resolves the association inside `@context.rubric_associations`,
    // so a cross-course association id is a 404, not a permission leak.
    if context_id != course_id {
        return Err(ApiError::NotFound);
    }

    // Canvas::SoftDeletable hides deleted rows from the context scope.
    if workflow_state == "deleted" {
        return Err(ApiError::NotFound);
    }

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let sql = format!(
        "UPDATE rubric_associations SET workflow_state = 'deleted', updated_at = now() \
         WHERE id = $1 RETURNING {ASSOCIATION_COLUMNS}"
    );
    let deleted = sqlx::query_as::<_, RubricAssociation>(&sql)
        .bind(association_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;

    refresh_rubric_association_counts(&state.db, rubric_id).await?;

    Ok(Json(deleted))
}

// -----------------------------------------------------------------------------
// Canvas nested route aliases
// -----------------------------------------------------------------------------

/// Ensure `rubric_id` exists and belongs to `course_id`.
/// Missing and mismatched rubrics both map to 404 so a course-scoped alias
/// never reveals rubrics from another course.
async fn verify_rubric_course(
    pool: &PgPool,
    course_id: i64,
    rubric_id: i64,
) -> Result<(), ApiError> {
    let row: Option<(i64,)> = sqlx::query_as(r#"SELECT course_id FROM rubrics WHERE id = $1"#)
        .bind(rubric_id)
        .fetch_optional(pool)
        .await?;

    match row {
        Some((rubric_course_id,)) if rubric_course_id == course_id => Ok(()),
        _ => Err(ApiError::NotFound),
    }
}

// -----------------------------------------------------------------------------
// Rubric imports (Canvas RubricsApiController#upload / #upload_status /
// -----------------------------------------------------------------------------
//
// star-lms stores rubrics as normalized rows, so import processing creates
// rubric_criteria and rubric_ratings rows. The import record tracks workflow
// state and progress for polling.
// -----------------------------------------------------------------------------

/// DB row type for rubric_imports query results (9 columns, no assembled JSON).
#[derive(Debug, sqlx::FromRow)]
struct RubricImportRow {
    id: i64,
    user_id: Option<i64>,
    attachment_id: Option<i64>,
    workflow_state: String,
    progress: i32,
    error_count: i32,
    error_data: serde_json::Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// Canvas-shaped rubric import response.
/// Maps to Canvas `RubricImport` JSON (app/models/rubric_import.rb).
#[derive(Debug, Serialize)]
pub struct RubricImportResponse {
    pub id: i64,
    pub user_id: Option<i64>,
    pub attachment_id: Option<i64>,
    pub workflow_state: String,
    pub progress: i32,
    pub error_count: i32,
    pub error_data: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment: Option<serde_json::Value>,
}

impl RubricImportResponse {
    fn from_row(row: RubricImportRow) -> Self {
        Self {
            id: row.id,
            user_id: row.user_id,
            attachment_id: row.attachment_id,
            workflow_state: row.workflow_state,
            progress: row.progress,
            error_count: row.error_count,
            error_data: row.error_data,
            created_at: row.created_at,
            updated_at: row.updated_at,
            user: None,
            attachment: None,
        }
    }
}

/// Request body for POST .../rubrics/upload.
#[derive(Debug, Default, Deserialize)]
pub struct UploadRubricRequest {
    pub attachment_id: Option<i64>,
}

/// Insert a new rubric_imports row and bump it to 'created' so the async
/// processor can pick it up. The attachment_id references an already-uploaded
/// file in the attachments table (created via the files API).
async fn create_rubric_import(
    pool: &PgPool,
    context_id: i64,
    context_type: &str,
    user_id: Option<i64>,
    attachment_id: i64,
) -> Result<RubricImportResponse, ApiError> {
    let row: RubricImportRow = sqlx::query_as(
        r#"
        INSERT INTO rubric_imports (context_id, context_type, attachment_id, user_id, workflow_state)
        VALUES ($1, $2, $3, $4, 'created')
        RETURNING
            id, user_id, attachment_id, workflow_state,
            progress, error_count, error_data, created_at, updated_at
        "#,
    )
    .bind(context_id)
    .bind(context_type)
    .bind(attachment_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;

    Ok(RubricImportResponse::from_row(row))
}

/// POST /courses/{courseId}/rubrics/upload  → 201
///
/// Accepts a JSON body with `attachment_id` referencing an already-uploaded
/// CSV file. Creates the RubricImport record and returns it immediately.
/// Canvas processes the file asynchronously; star-lms follows the same pattern.
async fn upload_rubric(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<UploadRubricRequest>,
) -> Result<Response, ApiError> {
    // Canvas grants `manage_rubrics` on the course to the built-in course
    // roles (`config/initializers/permissions_registry.rb`:
    // `manage_rubrics: true_for %w[DesignerEnrollment TaEnrollment
    // TeacherEnrollment AccountAdmin]`), so a course teacher passes the
    // permission and the request fails later, on the missing file.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let course_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM courses WHERE id = $1)")
            .bind(course_id)
            .fetch_one(&state.db)
            .await?;
    if !course_exists {
        return Err(ApiError::NotFound);
    }

    // Canvas renders `{"message": "No file attached"}` with a 400 when the
    // request carries no file (`app/controllers/rubrics_api_controller.rb:329-331`).
    let Some(attachment_id) = payload.attachment_id else {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "message": "No file attached" })),
        )
            .into_response());
    };

    let mut import =
        create_rubric_import(&state.db, course_id, "Course", Some(auth.id), attachment_id).await?;

    let user_row: Option<(String,)> = sqlx::query_as("SELECT name FROM users WHERE id = $1")
        .bind(auth.id)
        .fetch_optional(&state.db)
        .await?;
    let display_name = user_row.map(|(name,)| name);
    import.user = Some(serde_json::json!({
        "id": auth.id,
        "display_name": display_name,
    }));
    import.attachment = Some(serde_json::json!({
        "id": attachment_id,
    }));

    // Canvas `rubrics_api#upload` renders the import JSON with the default
    // status — 200, not :created (rubrics_api_controller.rb:339-344) — the
    // same as the account twin in `rubrics_api`.
    Ok((StatusCode::OK, Json(import)).into_response())
}

// -----------------------------------------------------------------------------
// Account-scoped rubric routes (Canvas rubrics_api account context)
// -----------------------------------------------------------------------------
//
// star-lms rubrics are course-scoped, so an account reaches the rubrics of
// the courses it owns (the same scope `#download_rubrics` uses for
// accounts). Account-level `manage_rubrics` maps to the site-admin role.

// -----------------------------------------------------------------------------
// Canvas nested route aliases
// -----------------------------------------------------------------------------

/// GET /courses/{courseId}/rubrics/{id}  → 200 (Canvas nested alias).
async fn get_course_rubric(
    State(state): State<AppState>,
    Path((course_id, rubric_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<RubricApiJson>, ApiError> {
    // Canvas checks `manage_rubrics` on the course *before* it looks the
    // rubric up (`app/controllers/rubrics_api_controller.rb:293`), so a
    // caller without the right gets 403 even for a missing rubric.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    verify_rubric_course(&state.db, course_id, rubric_id).await?;
    get_rubric(State(state), Path(rubric_id), auth).await
}

// CSV template + export (Canvas `RubricsApiController#upload_template` /
// `#download_rubrics`)
// ---------------------------------------------------------------------------

/// Canvas `RubricImport.template_file` verbatim: the CSV users fill in before
/// `POST .../rubrics/upload`.
const RUBRIC_IMPORT_TEMPLATE: &str = "\
Rubric Name,Criteria Name,Criteria Description,Criteria Enable Range,Rating Name,Rating Description,Rating Points,Rating Name,Rating Description,Rating Points,Rating Name,Rating Description,Rating Points\n\
Rubric 1,Criteria 1,Criteria 1 Description,false,Rating 1,Rating 1 Description,2,Rating 2,Rating 2 Description,1,Rating 3,Rating 3 Description,0\n\
Rubric 1,Criteria 2,Criteria 2 Description,false,Criteria 2 Rating 1,Rating Description,1,Criteria 2 Rating 2,Rating 2 Description,1\n";

/// `rubric_ids` from a Canvas export request (array or comma-separated ids).
#[derive(Debug, Default, Deserialize)]
pub struct DownloadRubrics {
    #[serde(default)]
    pub rubric_ids: Option<Vec<i64>>,
}

/// One criterion row of the export query, with its optional rating columns.
#[derive(Debug, sqlx::FromRow)]
struct ExportCriterionRow {
    criterion_id: i64,
    rubric_id: i64,
    description: String,
    long_description: Option<String>,
    criterion_use_range: bool,
    rating_description: Option<String>,
    rating_long_description: Option<String>,
    rating_points: Option<f64>,
}

/// Grouped criterion used to build one CSV row.
struct ExportCriterion {
    rubric_id: i64,
    description: String,
    long_description: Option<String>,
    criterion_use_range: bool,
    ratings: Vec<(String, Option<String>, f64)>,
}

fn csv_escape(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn csv_response(filename: &str, body: String) -> Response {
    // Canvas' `send_data` writes the attachment disposition in BOTH forms —
    // the plain one and the RFC 5987 one — and the binary transfer encoding
    // (`canvas-src/app/controllers/rubrics_api_controller.rb:350-357`).
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\"; filename*=UTF-8''{filename}"),
            ),
            (
                axum::http::HeaderName::from_static("content-transfer-encoding"),
                "binary".to_string(),
            ),
        ],
        body,
    )
        .into_response()
}

/// Canvas renders `{ "error": ... }` with 400/404 for export problems.
fn export_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

fn required_rubric_ids(params: DownloadRubrics) -> Option<Vec<i64>> {
    params.rubric_ids.filter(|ids| !ids.is_empty())
}

/// Load criteria (with ratings) for the given rubrics, ordered by position.
async fn export_criteria(
    pool: &PgPool,
    rubric_ids: &[i64],
) -> Result<Vec<ExportCriterion>, ApiError> {
    let rows: Vec<ExportCriterionRow> = sqlx::query_as(
        r#"
        SELECT rc.id AS criterion_id,
               rc.rubric_id,
               rc.description,
               rc.long_description,
               rc.criterion_use_range,
               rr.description AS rating_description,
               rr.long_description AS rating_long_description,
               rr.points AS rating_points
        FROM rubric_criteria rc
        LEFT JOIN rubric_ratings rr ON rr.criterion_id = rc.id
        WHERE rc.rubric_id = ANY($1)
        ORDER BY rc.rubric_id ASC, rc.position ASC, rc.id ASC, rr.position ASC, rr.id ASC
        "#,
    )
    .bind(rubric_ids)
    .fetch_all(pool)
    .await?;

    let mut criteria: Vec<ExportCriterion> = Vec::new();
    let mut last_id: Option<i64> = None;
    for row in rows {
        if last_id != Some(row.criterion_id) {
            criteria.push(ExportCriterion {
                rubric_id: row.rubric_id,
                description: row.description,
                long_description: row.long_description,
                criterion_use_range: row.criterion_use_range,
                ratings: Vec::new(),
            });
            last_id = Some(row.criterion_id);
        }
        if let (Some(description), Some(points)) = (row.rating_description, row.rating_points) {
            if let Some(criterion) = criteria.last_mut() {
                criterion
                    .ratings
                    .push((description, row.rating_long_description, points));
            }
        }
    }
    Ok(criteria)
}

/// Canvas `generate_rubrics_csv`: one row per criterion, padded rating triples.
fn rubrics_csv(rubrics: &[Rubric], criteria: &[ExportCriterion]) -> String {
    let max_ratings = criteria.iter().map(|c| c.ratings.len()).max().unwrap_or(0);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut headers = vec![
        "Rubric Name".to_string(),
        "Criteria Name".to_string(),
        "Criteria Description".to_string(),
        "Criteria Enable Range".to_string(),
    ];
    for _ in 0..max_ratings {
        headers.push("Rating Name".to_string());
        headers.push("Rating Description".to_string());
        headers.push("Rating Points".to_string());
    }
    rows.push(headers);

    for rubric in rubrics {
        for criterion in criteria.iter().filter(|c| c.rubric_id == rubric.id) {
            let mut row = vec![
                rubric.title.clone(),
                criterion.description.clone(),
                criterion.long_description.clone().unwrap_or_default(),
                criterion.criterion_use_range.to_string(),
            ];
            for index in 0..max_ratings {
                match criterion.ratings.get(index) {
                    Some((description, long_description, points)) => {
                        row.push(description.clone());
                        row.push(long_description.clone().unwrap_or_default());
                        row.push(points.to_string());
                    }
                    None => {
                        row.push(String::new());
                        row.push(String::new());
                        row.push(String::new());
                    }
                }
            }
            rows.push(row);
        }
    }

    let mut csv = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| csv_escape(cell))
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect::<Vec<_>>()
        .join("\n");
    csv.push('\n');
    csv
}

/// GET /rubrics/upload_template  → 200 text/csv attachment.
async fn upload_template(_auth: AuthUser) -> Response {
    csv_response(
        "import_rubric_template.csv",
        RUBRIC_IMPORT_TEMPLATE.to_string(),
    )
}

/// POST /courses/{courseId}/rubrics/download_rubrics  → 200 text/csv.
///
/// Canvas requires `read_rubrics` or `manage_rubrics`; any course enrollment
/// satisfies `read_rubrics` in star-lms.
async fn download_course_rubrics(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    ApiJson(params): ApiJson<DownloadRubrics>,
) -> Result<Response, ApiError> {
    let course_exists: Option<(i64,)> = sqlx::query_as("SELECT id FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    if course_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let Some(rubric_ids) = required_rubric_ids(params) else {
        return Ok(export_error(
            StatusCode::BAD_REQUEST,
            "No rubric IDs provided",
        ));
    };

    let rubrics: Vec<Rubric> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, points_possible, workflow_state, created_at, updated_at
        FROM rubrics
        WHERE course_id = $1 AND id = ANY($2) AND workflow_state != 'deleted'
        ORDER BY created_at ASC, id ASC
        "#,
    )
    .bind(course_id)
    .bind(&rubric_ids)
    .fetch_all(&state.db)
    .await?;

    if rubrics.is_empty() {
        return Ok(export_error(StatusCode::NOT_FOUND, "No rubrics found"));
    }

    let criteria = export_criteria(&state.db, &rubric_ids).await?;
    Ok(csv_response(
        "rubrics_export.csv",
        rubrics_csv(&rubrics, &criteria),
    ))
}

/// POST /accounts/{accountId}/rubrics/download_rubrics  → 200 text/csv.
///
/// Account-scoped export; star-lms rubrics live on courses, so the account's
/// courses are selected through `courses.account_id`. Account admin only.
///
/// Canvas loads the account, then authorizes `:read_rubrics` or
/// `:manage_rubrics` on it, and only then checks the `rubric_ids` parameter
/// (`app/controllers/rubrics_api_controller.rb:387-394`). The account admin of
/// account 6 holds `:manage_rubrics`, so the port must reach the parameter
/// check instead of refusing.
async fn download_account_rubrics(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    ApiJson(params): ApiJson<DownloadRubrics>,
) -> Result<Response, ApiError> {
    let account: Option<(i64,)> = sqlx::query_as("SELECT id FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_optional(&state.db)
        .await?;
    if account.is_none() {
        return Err(ApiError::NotFound);
    }

    // Canvas authorizes the account admin before it looks at the request
    // (`app/controllers/rubrics_api_controller.rb:387-394`): a site admin
    // holds the right on every account (the site admin account sits at the
    // top of every account chain) and an admin of the account itself holds it
    // too, so the account admin of account 6 reaches the parameter check.
    if !is_admin(&auth) && !is_account_admin(&state.db, auth.id, account_id).await? {
        return Err(ApiError::Forbidden);
    }

    let Some(rubric_ids) = required_rubric_ids(params) else {
        return Ok(export_error(
            StatusCode::BAD_REQUEST,
            "No rubric IDs provided",
        ));
    };

    let rubrics: Vec<Rubric> = sqlx::query_as(
        r#"
        SELECT r.id, r.course_id, r.title, r.points_possible, r.workflow_state,
               r.created_at, r.updated_at
        FROM rubrics r
        JOIN courses c ON c.id = r.course_id
        WHERE c.account_id = $1 AND r.id = ANY($2) AND r.workflow_state != 'deleted'
        ORDER BY r.created_at ASC, r.id ASC
        "#,
    )
    .bind(account_id)
    .bind(&rubric_ids)
    .fetch_all(&state.db)
    .await?;

    if rubrics.is_empty() {
        return Ok(export_error(StatusCode::NOT_FOUND, "No rubrics found"));
    }

    let criteria = export_criteria(&state.db, &rubric_ids).await?;
    Ok(csv_response(
        "rubrics_export.csv",
        rubrics_csv(&rubrics, &criteria),
    ))
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// PUT /courses/{courseId}/rubrics/{id}  → 200 (Canvas nested alias).
async fn update_course_rubric(
    State(state): State<AppState>,
    Path((course_id, rubric_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateRubric>,
) -> Result<Json<RubricResponse>, ApiError> {
    verify_rubric_course(&state.db, course_id, rubric_id).await?;
    update_rubric(State(state), Path(rubric_id), auth, Json(payload)).await
}

/// DELETE /courses/{courseId}/rubrics/{id}  → 204 (Canvas nested alias).
async fn delete_course_rubric(
    State(state): State<AppState>,
    Path((course_id, rubric_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    verify_rubric_course(&state.db, course_id, rubric_id).await?;
    delete_rubric(State(state), Path(rubric_id), auth).await
}

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(rubrics_api::router())
        // The peer reviews of an assignment.
        .route("/courses/{courseId}/rubrics", post(create_rubric))
        .route("/courses/{courseId}/rubrics", get(list_course_rubrics))
        .route("/courses/{courseId}/rubrics/{id}", get(get_course_rubric))
        .route(
            "/courses/{courseId}/rubrics/{id}",
            put(update_course_rubric),
        )
        .route(
            "/courses/{courseId}/rubrics/{id}",
            delete(delete_course_rubric),
        )


        .route("/rubrics/{id}", get(get_rubric))
        .route("/rubrics/{id}", put(update_rubric))
        .route("/rubrics/{id}", delete(delete_rubric))
        // Canvas rubric_assessment_api scope: assessment CRUD hangs off the
        // rubric association, not the rubric.
        .route(
            "/courses/{courseId}/rubric_associations/{rubric_association_id}/rubric_assessments",
            post(create_association_assessment),
        )
        .route(
            "/courses/{courseId}/rubric_associations/{rubric_association_id}/rubric_assessments/{id}",
            put(update_association_rubric_assessment),
        )
        .route(
            "/courses/{courseId}/rubric_associations/{rubric_association_id}/rubric_assessments/{id}",
            delete(delete_association_rubric_assessment),
        )
        // Canvas has no read route for a single rubric assessment at all:
        // `app/controllers/rubric_assessments_controller.rb` defines only
        // create/update/destroy, and canvas-src/config/routes.rb:2840-2842
        // declares the API surface as PUT/DELETE under the association. Reads
        // reach the client embedded in the submission
        // (`GET /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}`,
        // canvas-src/config/routes.rb:1547), so the flat
        // `GET /rubric_assessments/{id}` was invented surface and is gone.
        .route(
            "/courses/{courseId}/rubrics/{rubricId}/used_locations",
            get(list_used_locations),
        )
        // Canvas rubric_associations scope (course-scoped create/update/destroy).
        .route(
            "/courses/{courseId}/rubric_associations",
            post(create_rubric_association),
        )
        .route(
            "/courses/{courseId}/rubric_associations/{id}",
            put(update_rubric_association),
        )
        .route(
            "/courses/{courseId}/rubric_associations/{id}",
            delete(delete_course_rubric_association),
        )
        .route("/rubrics/upload_template", get(upload_template))
        .route("/courses/{courseId}/rubrics/upload", post(upload_rubric))
        // The upload status / imported-rubric reads live in
        // `rubrics_api::router()` below (the assessments lane); only the
        // course POST upload and the CSV template stay here.
        // The account rubric reads live in `rubrics_api::router()` below;
        // only the download exports stay here.
        .route(
            "/courses/{courseId}/rubrics/download_rubrics",
            post(download_course_rubrics),
        )
        .route(
            "/accounts/{accountId}/rubrics/download_rubrics",
            post(download_account_rubrics),
        )
}

#[cfg(test)]
mod tests {
    use super::{can_manage_rubrics, can_modify_assessment, is_valid_assessment_type};

    #[test]
    fn only_course_teachers_or_admins_can_manage_rubrics() {
        assert!(can_manage_rubrics(true, false));
        assert!(can_manage_rubrics(false, true));
        assert!(!can_manage_rubrics(false, false));
    }

    #[test]
    fn canvas_assessment_types_are_enforced() {
        assert!(is_valid_assessment_type("grading"));
        assert!(is_valid_assessment_type("peer_review"));
        assert!(is_valid_assessment_type("provisional_grade"));
        assert!(!is_valid_assessment_type("curve"));
        assert!(!is_valid_assessment_type(""));
    }

    #[test]
    fn assessment_write_policy_matches_canvas() {
        assert!(can_modify_assessment(true, false, false));
        assert!(can_modify_assessment(false, true, false));
        assert!(can_modify_assessment(false, false, true));
        assert!(!can_modify_assessment(false, false, false));
    }
}
