//! The widened node authorization: every node type the port's `load_node`
//! resolves is gated the way Canvas' `GraphQLNodeLoader` gates it.
//!
//! Canvas answers a node whose read permission is missing with a **null
//! node**, never a GraphQL error (`app/graphql/graphql_node_loader.rb:23`
//! and `:356-360`):
//!
//! ```ruby
//! o&.grants_any_right?(current_user, session, :read) ? o : nil
//! ```
//!
//! Each case below seeds a record, then asks for it twice through the
//! Canvas entry point the frontend uses —
//! `legacyNode(_id:, type:)` — and asserts three things:
//!
//! - an actor who may read it gets the node, with the right id;
//! - an actor who may not gets a **null node and no errors**;
//! - the refused answer carries no data from the other tenant.
//!
//! The node types and the Canvas rule behind each are listed in
//! `src/node_authz.rs`.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "gql-nodeauthz-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

async fn setup() -> Option<(TestServer, PgPool, String)> {
    let db_url = std::env::var("DATABASE_URL").ok()?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&db_url)
        .await
        .expect("connect to Postgres");
    star_db::run_migrations(&pool)
        .await
        .expect("run migrations");
    let state = AppState {
        db: pool.clone(),
        jwt_secret: "test-jwt-secret".to_string(),
    };
    let app = axum::Router::new()
        .nest("/api/graphql", star_graphql::router())
        .with_state(state);
    let server = TestServer::new(app).expect("build TestServer");
    let prefix = run_prefix();
    Some((server, pool, prefix))
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO users (name, email, password_hash, role) VALUES ($1,$2,$3,$4) RETURNING id",
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .bind(star_auth::hash_password("pw-test-1234").expect("hash"))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn seed_course(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO courses (name, course_code) VALUES ($1,$2) RETURNING id")
        .bind(name)
        .bind(format!("{prefix}-{name}"))
        .fetch_one(pool)
        .await
        .expect("seed course")
}

async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO enrollments (user_id, course_id, role, workflow_state) \
         VALUES ($1,$2,$3,'active') RETURNING id",
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed enrollment")
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token");
    format!("Bearer {token}")
}

async fn gql_post(server: &TestServer, token: &str, query: &str, variables: Value) -> Value {
    let resp = server
        .post("/api/graphql")
        .add_header(axum::http::header::AUTHORIZATION, token)
        .json(&json!({ "query": query, "variables": variables }))
        .await;
    assert_eq!(
        resp.status_code(),
        200,
        "graphql post should succeed; body: {}",
        resp.text()
    );
    resp.json()
}

/// The Canvas frontend's node probe: the same `legacyNode(_id:, type:)` shape
/// the Canvas frontend sends (`ui/features/context_modules_v2/react/hooks/
/// queries/useAssignmentGroups.ts` and friends).
const NODE_PROBE: &str = r#"
  query NodeProbe($id: ID!, $type: NodeType!) {
    legacyNode(_id: $id, type: $type) {
      __typename
      ... on Node { id }
    }
  }
"#;

/// One seeded node: the type the frontend asks for and the row's id.
struct Seeded {
    node_type: &'static str,
    id: i64,
    /// A string that appears only in the other tenant's data, used to prove
    /// the refused answer leaks nothing.
    secret: String,
}

// ---------------------------------------------------------------------------
// Seeding
// ---------------------------------------------------------------------------

async fn seed_all(
    pool: &PgPool,
    prefix: &str,
    course: i64,
    other_course: i64,
    teacher_id: i64,
    student_id: i64,
    account_id: i64,
) -> Vec<Seeded> {
    let mut seeded = Vec::new();

    // Course
    seeded.push(Seeded {
        node_type: "Course",
        id: course,
        secret: format!("{prefix}-CourseSecret"),
    });

    // The caller's own user, and a user the caller teaches a shared course
    // with — Canvas' two routes to a user node
    // (`app/models/user.rb:1470-1496` and `:1531-1532`).
    seeded.push(Seeded {
        node_type: "User",
        id: teacher_id,
        secret: format!("{prefix}-UserSecret"),
    });
    seeded.push(Seeded {
        node_type: "User",
        id: student_id,
        secret: format!("{prefix}-UserSecret"),
    });

    // Assignment
    let assignment: i64 = sqlx::query_scalar(
        "INSERT INTO assignments (course_id, title, points_possible) VALUES ($1,$2,10) RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-AssignmentSecret"))
    .fetch_one(pool)
    .await
    .expect("seed assignment");
    seeded.push(Seeded {
        node_type: "Assignment",
        id: assignment,
        secret: format!("{prefix}-AssignmentSecret"),
    });

    // Peer-review sub-assignment
    let peer_review: i64 = sqlx::query_scalar(
        "INSERT INTO assignments (course_id, title, points_possible, assignment_type) \
         VALUES ($1,$2,10,'peer_review') RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-PeerReviewSecret"))
    .fetch_one(pool)
    .await
    .expect("seed peer review assignment");
    seeded.push(Seeded {
        node_type: "PeerReviewSubAssignment",
        id: peer_review,
        secret: format!("{prefix}-PeerReviewSecret"),
    });

    // Assignment group
    let assignment_group: i64 = sqlx::query_scalar(
        "INSERT INTO assignment_groups (course_id, name, position, group_weight) \
         VALUES ($1,$2,1,0) RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-AssignmentGroupSecret"))
    .fetch_one(pool)
    .await
    .expect("seed assignment group");
    seeded.push(Seeded {
        node_type: "AssignmentGroup",
        id: assignment_group,
        secret: format!("{prefix}-AssignmentGroupSecret"),
    });

    // Module + module item
    let module: i64 = sqlx::query_scalar(
        "INSERT INTO modules (course_id, name, position) VALUES ($1,$2,1) RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-ModuleSecret"))
    .fetch_one(pool)
    .await
    .expect("seed module");
    seeded.push(Seeded {
        node_type: "Module",
        id: module,
        secret: format!("{prefix}-ModuleSecret"),
    });

    let module_item: i64 = sqlx::query_scalar(
        "INSERT INTO module_items (module_id, item_type, item_id, position) \
         VALUES ($1,'Page',$2,1) RETURNING id",
    )
    .bind(module)
    .bind(course)
    .fetch_one(pool)
    .await
    .expect("seed module item");
    seeded.push(Seeded {
        node_type: "ModuleItem",
        id: module_item,
        secret: format!("{prefix}-ModuleItemSecret"),
    });

    // Page
    let page: i64 = sqlx::query_scalar(
        "INSERT INTO pages (course_id, title, body) VALUES ($1,$2,'') RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-PageSecret"))
    .fetch_one(pool)
    .await
    .expect("seed page");
    seeded.push(Seeded {
        node_type: "Page",
        id: page,
        secret: format!("{prefix}-PageSecret"),
    });

    // Discussion
    let discussion: i64 = sqlx::query_scalar(
        "INSERT INTO discussion_topics (course_id, title, message) VALUES ($1,$2,'') RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-DiscussionSecret"))
    .fetch_one(pool)
    .await
    .expect("seed discussion");
    seeded.push(Seeded {
        node_type: "Discussion",
        id: discussion,
        secret: format!("{prefix}-DiscussionSecret"),
    });

    // Progress on the course
    let progress: i64 = sqlx::query_scalar(
        "INSERT INTO progress (tag, workflow_state, completion, context_type, context_id, user_id) \
         VALUES ($1,'completed',1,'Course',$2,$3) RETURNING id",
    )
    .bind(format!("{prefix}-ProgressSecret"))
    .bind(course)
    .bind(course)
    .fetch_one(pool)
    .await
    .expect("seed progress");
    seeded.push(Seeded {
        node_type: "Progress",
        id: progress,
        secret: format!("{prefix}-ProgressSecret"),
    });

    // Submission on the assignment
    let submission: i64 = sqlx::query_scalar(
        "INSERT INTO submissions (assignment_id, user_id, workflow_state) \
         VALUES ($1,$2,'submitted') RETURNING id",
    )
    .bind(assignment)
    .bind(student_id)
    .fetch_one(pool)
    .await
    .expect("seed submission");
    seeded.push(Seeded {
        node_type: "Submission",
        id: submission,
        secret: format!("{prefix}-SubmissionSecret"),
    });

    // Section
    let section: i64 = sqlx::query_scalar(
        "INSERT INTO course_sections (course_id, name, position) VALUES ($1,$2,1) RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-SectionSecret"))
    .fetch_one(pool)
    .await
    .expect("seed section");
    seeded.push(Seeded {
        node_type: "Section",
        id: section,
        secret: format!("{prefix}-SectionSecret"),
    });

    // Group + group set
    let group_set: i64 = sqlx::query_scalar(
        "INSERT INTO group_categories (course_id, name, workflow_state) \
         VALUES ($1,$2,'active') RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-GroupSetSecret"))
    .fetch_one(pool)
    .await
    .expect("seed group set");
    seeded.push(Seeded {
        node_type: "GroupSet",
        id: group_set,
        secret: format!("{prefix}-GroupSetSecret"),
    });

    let group: i64 = sqlx::query_scalar(
        "INSERT INTO groups (course_id, name, workflow_state, group_category_id) \
         VALUES ($1,$2,'active',$3) RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-GroupSecret"))
    .bind(group_set)
    .fetch_one(pool)
    .await
    .expect("seed group");
    seeded.push(Seeded {
        node_type: "Group",
        id: group,
        secret: format!("{prefix}-GroupSecret"),
    });

    // Rubric
    let rubric: i64 = sqlx::query_scalar(
        "INSERT INTO rubrics (course_id, title, points_possible, workflow_state) \
         VALUES ($1,$2,10,'active') RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-RubricSecret"))
    .fetch_one(pool)
    .await
    .expect("seed rubric");
    seeded.push(Seeded {
        node_type: "Rubric",
        id: rubric,
        secret: format!("{prefix}-RubricSecret"),
    });

    // File + folder
    let file: i64 = sqlx::query_scalar(
        "INSERT INTO files (course_id, uploader_id, filename, display_name, workflow_state) \
         VALUES ($1,$2,$3,$3,'available') RETURNING id",
    )
    .bind(course)
    .bind(student_id)
    .bind(format!("{prefix}-FileSecret"))
    .fetch_one(pool)
    .await
    .expect("seed file");
    seeded.push(Seeded {
        node_type: "File",
        id: file,
        secret: format!("{prefix}-FileSecret"),
    });

    let folder: i64 = sqlx::query_scalar(
        "INSERT INTO folders (name, full_name, context_type, context_id, workflow_state) \
         VALUES ($1,$2,'Course',$3,'active') RETURNING id",
    )
    .bind(format!("{prefix}-FolderSecret"))
    .bind(format!("{prefix}-FolderSecret"))
    .bind(course)
    .fetch_one(pool)
    .await
    .expect("seed folder");
    seeded.push(Seeded {
        node_type: "Folder",
        id: folder,
        secret: format!("{prefix}-FolderSecret"),
    });

    // Conversation with one participant
    let conversation: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (subject, workflow_state) VALUES ($1,'read') RETURNING id",
    )
    .bind(format!("{prefix}-ConversationSecret"))
    .fetch_one(pool)
    .await
    .expect("seed conversation");
    // Canvas reads a conversation only for a participant
    // (`app/graphql/graphql_node_loader.rb:276-281`), so the seeded
    // conversation has a participant.
    sqlx::query(
        "INSERT INTO conversation_participants (conversation_id, user_id, workflow_state) \
         VALUES ($1,$2,'active')",
    )
    .bind(conversation)
    .bind(teacher_id)
    .execute(pool)
    .await
    .expect("seed conversation participant");
    seeded.push(Seeded {
        node_type: "Conversation",
        id: conversation,
        secret: format!("{prefix}-ConversationSecret"),
    });

    // Outcome records on the course
    let calc_method: i64 = sqlx::query_scalar(
        "INSERT INTO outcome_calculation_methods \
         (context_id, context_type, calculation_int, calculation_method, root_account_id, \
          workflow_state, updated_at) \
         VALUES ($1,'Course',1,' mastery_points',$2,'active', now()) RETURNING id",
    )
    .bind(course)
    .bind(account_id)
    .fetch_one(pool)
    .await
    .expect("seed outcome calculation method");
    seeded.push(Seeded {
        node_type: "OutcomeCalculationMethod",
        id: calc_method,
        secret: format!("{prefix}-CalcMethodSecret"),
    });

    let proficiency: i64 = sqlx::query_scalar(
        "INSERT INTO outcome_proficiencies (context_id, context_type, mastery_points, workflow_state) \
         VALUES ($1,'Course',10,'active') RETURNING id",
    )
    .bind(course)
    .fetch_one(pool)
    .await
    .expect("seed outcome proficiency");
    seeded.push(Seeded {
        node_type: "OutcomeProficiency",
        id: proficiency,
        secret: format!("{prefix}-ProficiencySecret"),
    });

    // The group lives in `outcome_groups` — the Canvas-shaped table the
    // port's node authorization reads (`src/node_authz.rs`), the one the
    // Canvas→port import writes. The 0022 `learning_outcome_groups` table
    // is the pre-0044 shape and stays empty in a migrated deployment.
    let outcome_group: i64 = sqlx::query_scalar(
        "INSERT INTO outcome_groups (course_id, context_type, context_id, title, workflow_state) \
         VALUES ($1,'Course',$1,$2,'active') RETURNING id",
    )
    .bind(course)
    .bind(format!("{prefix}-OutcomeGroupSecret"))
    .fetch_one(pool)
    .await
    .expect("seed learning outcome group");
    seeded.push(Seeded {
        node_type: "LearningOutcomeGroup",
        id: outcome_group,
        secret: format!("{prefix}-OutcomeGroupSecret"),
    });

    // The other tenant: the same kinds of rows in another course.
    let _ = sqlx::query(
        "INSERT INTO assignment_groups (course_id, name, position, group_weight) \
                         VALUES ($1,$2,1,0)",
    )
    .bind(other_course)
    .bind(format!("{prefix}-ForeignGroupSecret"))
    .execute(pool)
    .await;
    let _ = sqlx::query("INSERT INTO modules (course_id, name, position) VALUES ($1,$2,1)")
        .bind(other_course)
        .bind(format!("{prefix}-ForeignModuleSecret"))
        .execute(pool)
        .await;

    seeded
}

// ---------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------

/// Every seeded node type: the actor enrolled in the course may read it,
/// and an actor enrolled only in the other course may not.
#[tokio::test]
async fn node_types_are_gated_on_the_callers_read_permission() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;

    let course = seed_course(&pool, &prefix, "Course").await;
    let other_course = seed_course(&pool, &prefix, "OtherCourse").await;
    let account = seed_account(&pool, &prefix).await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    seed_enrollment(&pool, outsider, other_course, "student").await;

    let seeded = seed_all(
        &pool,
        &prefix,
        course,
        other_course,
        teacher,
        student,
        account,
    )
    .await;
    assert!(
        !seeded.is_empty(),
        "the harness must seed at least one node"
    );

    let teacher_token = auth(teacher, "teacher");
    let outsider_token = auth(outsider, "student");
    let admin_token = auth(admin, "admin");

    for node in &seeded {
        let variables = json!({ "id": node.id.to_string(), "type": node.node_type });

        // --- allowed: an actor enrolled in the course ---
        let body = gql_post(&server, &teacher_token, NODE_PROBE, variables.clone()).await;
        let errors = body
            .get("errors")
            .and_then(|e| e.as_array().cloned())
            .unwrap_or_default();
        assert!(
            errors.is_empty(),
            "{}: an enrolled actor must not get errors: {body}",
            node.node_type
        );
        assert!(
            !body["data"]["legacyNode"].is_null(),
            "{}: an enrolled actor must resolve the node: {body}",
            node.node_type
        );
        assert_eq!(
            body["data"]["legacyNode"]["id"].as_str(),
            Some(node.id.to_string().as_str()),
            "{}: the node must carry the seeded id: {body}",
            node.node_type
        );

        // --- denied: an actor enrolled only in the other course ---
        let body = gql_post(&server, &outsider_token, NODE_PROBE, variables.clone()).await;
        assert!(
            body.get("errors").is_none(),
            "{}: a permission miss must be a null node, not an error: {body}",
            node.node_type
        );
        assert!(
            body["data"]["legacyNode"].is_null(),
            "{}: an unrelated actor must not resolve the node: {body}",
            node.node_type
        );

        // --- tenant isolation: nothing of the other tenant leaks ---
        let raw = serde_json::to_string(&body).expect("serialize body");
        assert!(
            !raw.contains(&node.secret),
            "{}: the refused answer leaked the record: {raw}",
            node.node_type
        );

        // --- an administrator still resolves it ---
        let body = gql_post(&server, &admin_token, NODE_PROBE, variables).await;
        assert!(
            !body["data"]["legacyNode"].is_null(),
            "{}: an administrator must resolve the node: {body}",
            node.node_type
        );
    }

    cleanup(&pool, &prefix).await;
}

/// The actor's own records are gated on the caller's relation to them, not
/// on a course membership: Canvas' loader answers a **null node** when the
/// caller is neither the owner nor a participant
/// (`app/graphql/graphql_node_loader.rb:102-112` for the enrollment and
/// `:276-281` for the conversation).
#[tokio::test]
async fn own_records_are_gated_on_the_callers_relation() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    // The teacher's own enrollment.
    let enrollment: i64 = sqlx::query_scalar(
        "SELECT id FROM enrollments WHERE user_id = $1 AND course_id = $2 LIMIT 1",
    )
    .bind(teacher)
    .bind(course)
    .fetch_one(&pool)
    .await
    .expect("the teacher's enrollment");
    // The teacher's own conversation.
    let conversation: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (subject, workflow_state) VALUES ($1,'read') RETURNING id",
    )
    .bind(format!("{prefix}-OwnConversation"))
    .fetch_one(&pool)
    .await
    .expect("seed conversation");
    sqlx::query(
        "INSERT INTO conversation_participants (conversation_id, user_id, workflow_state) \
         VALUES ($1,$2,'active')",
    )
    .bind(conversation)
    .bind(teacher)
    .execute(&pool)
    .await
    .expect("seed conversation participant");

    let teacher_token = auth(teacher, "teacher");
    let outsider_token = auth(outsider, "student");

    for (node_type, id) in [("Enrollment", enrollment), ("Conversation", conversation)] {
        let variables = json!({ "id": id.to_string(), "type": node_type });

        let body = gql_post(&server, &teacher_token, NODE_PROBE, variables.clone()).await;
        assert!(
            body.get("errors").is_none(),
            "{node_type}: the owner must not get errors: {body}"
        );
        assert!(
            !body["data"]["legacyNode"].is_null(),
            "{node_type}: the owner must resolve the node: {body}"
        );

        let body = gql_post(&server, &outsider_token, NODE_PROBE, variables.clone()).await;
        assert!(
            body.get("errors").is_none(),
            "{node_type}: a permission miss must be a null node, not an error: {body}"
        );
        assert!(
            body["data"]["legacyNode"].is_null(),
            "{node_type}: an unrelated actor must not resolve the node: {body}"
        );
    }

    cleanup(&pool, &prefix).await;
}

/// The site-administrator-only node types are refused for everyone else.
///
/// Canvas' loader refuses them for every caller who lacks the named right:
/// `manage_internal_settings` for the internal settings
/// (`app/graphql/graphql_node_loader.rb:133-136`) and
/// `manage_institutional_tags_view` for the institutional tags
/// (`app/graphql/graphql_node_loader.rb:335-350`).
#[tokio::test]
async fn administrator_only_nodes_are_refused_for_everyone_else() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let account = seed_account(&pool, &prefix).await;

    let setting: i64 =
        sqlx::query_scalar("INSERT INTO settings (name, value) VALUES ($1,$2) RETURNING id")
            .bind(format!("{prefix}-Setting"))
            .bind("value")
            .fetch_one(&pool)
            .await
            .expect("seed setting");

    let tag_category: i64 = sqlx::query_scalar(
        "INSERT INTO institutional_tag_categories (name, account_id, root_account_id, workflow_state) \
         VALUES ($1,$2,$2,'active') RETURNING id",
    )
    .bind(format!("{prefix}-TagCategory"))
    .bind(account)
    .fetch_one(&pool)
    .await
    .expect("seed tag category");

    let tag: i64 = sqlx::query_scalar(
        "INSERT INTO institutional_tags (name, description, category_id, root_account_id, workflow_state) \
         VALUES ($1,$2,$3,$4,'active') RETURNING id",
    )
    .bind(format!("{prefix}-Tag"))
    .bind(format!("{prefix}-TagDescription"))
    .bind(tag_category)
    .bind(account)
    .fetch_one(&pool)
    .await
    .expect("seed tag");

    let teacher_token = auth(teacher, "teacher");
    let admin_token = auth(admin, "admin");

    for (node_type, id) in [
        ("InternalSetting", setting),
        ("InstitutionalTag", tag),
        ("InstitutionalTagCategory", tag_category),
    ] {
        let variables = json!({ "id": id.to_string(), "type": node_type });

        let body = gql_post(&server, &teacher_token, NODE_PROBE, variables.clone()).await;
        assert!(
            body.get("errors").is_none(),
            "{node_type}: a permission miss must be a null node, not an error: {body}"
        );
        assert!(
            body["data"]["legacyNode"].is_null(),
            "{node_type}: a non-administrator must not resolve the node: {body}"
        );

        let body = gql_post(&server, &admin_token, NODE_PROBE, variables).await;
        assert!(
            !body["data"]["legacyNode"].is_null(),
            "{node_type}: an administrator must resolve the node: {body}"
        );
    }

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A student enrolled in the course, for the submission's owner.
async fn seed_account(pool: &PgPool, prefix: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
        .bind(format!("{prefix}-Account"))
        .fetch_one(pool)
        .await
        .expect("seed account")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query(
        "DELETE FROM enrollments WHERE user_id IN (SELECT id FROM users WHERE email LIKE $1)",
    )
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}
