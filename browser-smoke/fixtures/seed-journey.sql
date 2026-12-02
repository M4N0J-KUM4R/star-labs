-- Browser-smoke fixture for the matched teacher/student journey
-- (teacher creates assignment -> student uploads and submits -> teacher posts
-- grade -> student reloads and sees it).
--
-- Applied by .github/workflows/browser-smoke.yml in bash glob order. This
-- fragment is FULLY SELF-SUFFICIENT and order-independent: it owns two
-- accounts (the two tenants), three users, one course, two enrollments and one
-- assignment group, with sentinel ids in the 997xxx range (disjoint from
-- seed.sql's 990xxx and the other journey fragments' 991xxx..996xxx).
--
-- The assignment itself is NOT seeded: the journey creates it through the real
-- form, so the write is the journey's own.
--
-- Tenants: account 997001 owns the course; the third user belongs to the other
-- tenant (997002) and is enrolled nowhere, which is what makes the
-- cross-tenant denial a real denial rather than an empty page.
--
-- Password hash: argon2id PHC string for "SmokeTest-123!" (Rust argon2 crate
-- defaults: v=19, m=19456, t=2, p=1) — identical to seed.sql, so the journey
-- logs in through the normal form path.

BEGIN;

-- Children first for the FKs. The order is load-bearing:
-- account_users -> accounts/users; enrollments -> users/courses;
-- assignments -> assignment_groups/courses; and assignment_groups ->
-- courses, which does NOT cascade (assignment_groups_course_id_fkey), so
-- the group has to go before its course. The journey's own rows are removed
-- by course scope, so a re-run after the journey wrote an assignment, a
-- submission, an attachment and a grading comment still applies cleanly:
-- submission_comments.submission_id does not cascade either.
DELETE FROM account_users    WHERE id IN (997101, 997102, 997103);
DELETE FROM enrollments      WHERE id IN (997201, 997202);
DELETE FROM submission_comments
  WHERE submission_id IN (SELECT id FROM submissions
                          WHERE assignment_id IN (SELECT id FROM assignments WHERE course_id = 997101));
DELETE FROM submission_files
  WHERE submission_id IN (SELECT id FROM submissions
                          WHERE assignment_id IN (SELECT id FROM assignments WHERE course_id = 997101));
DELETE FROM submissions     WHERE assignment_id IN (SELECT id FROM assignments WHERE course_id = 997101);
DELETE FROM assignments     WHERE course_id = 997101;
DELETE FROM assignment_groups WHERE id = 997021;
DELETE FROM courses          WHERE id = 997101;
DELETE FROM accounts         WHERE id IN (997001, 997002);
DELETE FROM users            WHERE id IN (997011, 997012, 997013);

-- Two tenants. Each is its own root account, the shape
-- migration/tools/reconcile/fixtures/source_two_tenants.json models.
INSERT INTO accounts (id, name, parent_account_id, workflow_state) VALUES
  (997001, 'Journey Tenant A', NULL, 'active'),
  (997002, 'Journey Tenant B', NULL, 'active');

-- Users: the teacher and the student are in tenant A; the third user is in
-- tenant B and is enrolled in nothing.
INSERT INTO users (id, name, email, password_hash, role) VALUES
  (997011, 'Journey Smoke Teacher', 'journey-teacher@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'teacher'),
  (997012, 'Journey Smoke Student', 'journey-student@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student'),
  (997013, 'Journey Smoke Outsider', 'journey-outsider@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student');

-- Membership: teacher and student in tenant A, outsider in tenant B. The
-- outsider is deliberately NOT an account admin of tenant A and holds the
-- global role 'student', so nothing but an enrollment can open the course.
INSERT INTO account_users (id, account_id, user_id, role) VALUES
  (997101, 997001, 997011, 'admin'),
  (997102, 997001, 997012, 'student'),
  (997103, 997002, 997013, 'student');

-- The course lives in tenant A.
INSERT INTO courses (id, name, course_code, account_id, workflow_state) VALUES
  (997101, 'Journey Parity Course', 'SMOKE-971', 997001, 'available');

-- Real enrollments: the teacher teaches it, the student is graded in it.
INSERT INTO enrollments (id, user_id, course_id, role, workflow_state) VALUES
  (997201, 997011, 997101, 'teacher', 'active'),
  (997202, 997012, 997101, 'student', 'active');

-- One assignment group, so the assignment the teacher creates lands in a named
-- bucket on the assignments index.
INSERT INTO assignment_groups (id, course_id, name, position) VALUES
  (997021, 997101, 'Journey Essays', 1);

-- Re-base every touched sequence past the sentinel ids so later inserts (the
-- journey writes assignments, submissions and attachments) never collide.
SELECT setval('users_id_seq',             (SELECT GREATEST(MAX(id), 997013) FROM users));
SELECT setval('accounts_id_seq',          (SELECT GREATEST(MAX(id), 997002) FROM accounts));
SELECT setval('account_users_id_seq',     (SELECT GREATEST(MAX(id), 997103) FROM account_users));
SELECT setval('courses_id_seq',           (SELECT GREATEST(MAX(id), 997101) FROM courses));
SELECT setval('enrollments_id_seq',       (SELECT GREATEST(MAX(id), 997202) FROM enrollments));
SELECT setval('assignment_groups_id_seq', (SELECT GREATEST(MAX(id), 997021) FROM assignment_groups));
SELECT setval('assignments_id_seq',       (SELECT GREATEST(COALESCE(MAX(id), 0), 997031) FROM assignments));
SELECT setval('submissions_id_seq',       (SELECT GREATEST(COALESCE(MAX(id), 0), 997041) FROM submissions));
SELECT setval('submission_files_id_seq',  (SELECT GREATEST(COALESCE(MAX(id), 0), 997051) FROM submission_files));

COMMIT;
