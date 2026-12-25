-- The module journey's own fixture.
--
-- Its own course, its own two tenants and its own three people, so the
-- journey never depends on what another journey's seed left behind and a
-- change in another fixture cannot break this one.
--
-- Sentinel range: 999xxx. Every other fixture owns its own range — 990xxx is
-- seed.sql, 991xxx the auth journey, 992xxx the assignments journey, 993xxx
-- the discussions journey, 994xxx the quizzes journey, 995xxx the settings
-- journey, 996xxx the grading journey, 997xxx the matched journey and 998xxx
-- the onboarding journey — and a fixture that reuses a range destroys the
-- other's rows: seed-settings.sql deletes the course 995101 and the
-- enrollments of it, so a fixture on that range loses its course to the next
-- seed file in glob order.
--
-- Ids: accounts 999001-999002, users 999011-999013, account_users
-- 999021-999023, course 999101, enrollments 999201-999202, modules
-- 999401-999403, module_items 999501-999502, page 999601, assignment 999602.

BEGIN;

-- Children first, so the FKs are satisfied.
DELETE FROM module_items    WHERE id IN (999501, 999502);
DELETE FROM modules         WHERE id IN (999401, 999402, 999403);
DELETE FROM enrollments     WHERE id IN (999201, 999202);
DELETE FROM pages           WHERE id = 999601;
DELETE FROM assignments     WHERE id = 999602;
DELETE FROM courses         WHERE id = 999101;
DELETE FROM account_users   WHERE id IN (999021, 999022, 999023);
DELETE FROM users           WHERE id IN (999011, 999012, 999013);
DELETE FROM accounts        WHERE id IN (999001, 999002);

-- Two tenants, so "somebody from another tenant" is a real other tenant.
INSERT INTO accounts (id, name, parent_account_id, workflow_state) VALUES
  (999001, 'Modules Tenant A', NULL, 'active'),
  (999002, 'Modules Tenant B', NULL, 'active');

-- The teacher and the student are in tenant A; the outsider is in tenant B
-- and is enrolled in nothing, so only an enrollment can open the course.
INSERT INTO users (id, name, email, password_hash, role) VALUES
  (999011, 'Modules Smoke Teacher', 'modules-teacher@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'teacher'),
  (999012, 'Modules Smoke Student', 'modules-student@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student'),
  (999013, 'Modules Smoke Outsider', 'modules-outsider@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student');

INSERT INTO account_users (id, account_id, user_id, role) VALUES
  (999021, 999001, 999011, 'admin'),
  (999022, 999001, 999012, 'student'),
  (999023, 999002, 999013, 'student');

-- The course lives in tenant A and has NO front page, so its home renders
-- the MODULES branch of course home — the branch this journey reads.
INSERT INTO courses (id, name, course_code, account_id, workflow_state) VALUES
  (999101, 'Modules Smoke Course', 'SMOKE-991', 999001, 'available');

INSERT INTO enrollments (id, user_id, course_id, role, workflow_state) VALUES
  (999201, 999011, 999101, 'teacher', 'active'),
  (999202, 999012, 999101, 'student', 'active');

-- Three modules: one published, one published and empty, and one that is
-- still a draft. Canvas hides a draft module from a student and shows it to
-- a teacher, so the draft is what proves the two roles see different
-- things.
INSERT INTO modules (id, course_id, name, position, workflow_state) VALUES
  (999401, 999101, 'Modules Published Module', 1, 'active'),
  (999402, 999101, 'Modules Second Module', 2, 'active'),
  (999403, 999101, 'Modules Draft Module', 3, 'unpublished');

-- One item in the first module, pointing at an assignment, and one in the
-- second, pointing at a page, so the modules carry content as well as names.
INSERT INTO module_items
  (id, module_id, item_type, item_id, position, title, indent, workflow_state)
VALUES
  (999501, 999401, 'Assignment', 999602, 1, 'Modules Module Item', 0, 'active'),
  (999502, 999402, 'Page', 999601, 1, 'Modules Second Module Item', 0, 'active');

-- The content the items point at. An assignment and a page, so the item
-- types are real rows rather than dangling ids.
INSERT INTO pages (id, course_id, title, body, workflow_state, front_page)
VALUES
  (999601, 999101, 'Modules Module Page',
   '<p>The page the module item points at.</p>', 'active', false);

INSERT INTO assignments (id, course_id, title, workflow_state)
VALUES
  (999602, 999101, 'Modules Module Assignment', 'published');

-- Re-base every touched sequence past the sentinel ids so the journey's own
-- inserts (it creates a module) never collide with the fixture.
SELECT setval('users_id_seq',         (SELECT GREATEST(MAX(id), 999013) FROM users));
SELECT setval('accounts_id_seq',      (SELECT GREATEST(MAX(id), 999002) FROM accounts));
SELECT setval('account_users_id_seq', (SELECT GREATEST(MAX(id), 999023) FROM account_users));
SELECT setval('courses_id_seq',       (SELECT GREATEST(MAX(id), 999101) FROM courses));
SELECT setval('enrollments_id_seq',   (SELECT GREATEST(MAX(id), 999202) FROM enrollments));
SELECT setval('modules_id_seq',       (SELECT GREATEST(MAX(id), 999403) FROM modules));
SELECT setval('module_items_id_seq',  (SELECT GREATEST(MAX(id), 999502) FROM module_items));
SELECT setval('pages_id_seq',         (SELECT GREATEST(MAX(id), 999601) FROM pages));
SELECT setval('assignments_id_seq',   (SELECT GREATEST(MAX(id), 999602) FROM assignments));

COMMIT;
