-- The module journey's own fixture.
--
-- Its own course, its own two tenants and its own three people, so the
-- journey never depends on what another journey's seed left behind and a
-- change in another fixture cannot break this one.
--
-- Sentinel range: 995xxx.

BEGIN;

-- Children first, so the FKs are satisfied.
DELETE FROM module_items    WHERE id IN (995501, 995502);
DELETE FROM modules         WHERE id IN (995401, 995402, 995403);
DELETE FROM enrollments     WHERE id IN (995201, 995202);
DELETE FROM courses         WHERE id = 995101;
DELETE FROM account_users   WHERE id IN (995101, 995102, 995103);
DELETE FROM users           WHERE id IN (995011, 995012, 995013);
DELETE FROM accounts        WHERE id IN (995001, 995002);

-- Two tenants, so "somebody from another tenant" is a real other tenant.
INSERT INTO accounts (id, name, parent_account_id, workflow_state) VALUES
  (995001, 'Modules Tenant A', NULL, 'active'),
  (995002, 'Modules Tenant B', NULL, 'active');

-- The teacher and the student are in tenant A; the outsider is in tenant B
-- and is enrolled in nothing, so only an enrollment can open the course.
INSERT INTO users (id, name, email, password_hash, role) VALUES
  (995011, 'Modules Smoke Teacher', 'modules-teacher@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'teacher'),
  (995012, 'Modules Smoke Student', 'modules-student@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student'),
  (995013, 'Modules Smoke Outsider', 'modules-outsider@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student');

INSERT INTO account_users (id, account_id, user_id, role) VALUES
  (995101, 995001, 995011, 'admin'),
  (995102, 995001, 995012, 'student'),
  (995103, 995002, 995013, 'student');

-- The course lives in tenant A and has NO front page, so its home renders
-- the MODULES branch of course home — the branch this journey reads.
INSERT INTO courses (id, name, course_code, account_id, workflow_state) VALUES
  (995101, 'Modules Smoke Course', 'SMOKE-951', 995001, 'available');

INSERT INTO enrollments (id, user_id, course_id, role, workflow_state) VALUES
  (995201, 995011, 995101, 'teacher', 'active'),
  (995202, 995012, 995101, 'student', 'active');

-- Three modules: one published, one published and empty, and one that is
-- still a draft. Canvas hides a draft module from a student and shows it to
-- a teacher, so the draft is what proves the two roles see different
-- things.
INSERT INTO modules (id, course_id, name, position, workflow_state) VALUES
  (995401, 995101, 'Modules Published Module', 1, 'active'),
  (995402, 995101, 'Modules Second Module', 2, 'active'),
  (995403, 995101, 'Modules Draft Module', 3, 'unpublished');

-- One item in the first module, pointing at an assignment, so the module
-- carries content as well as a name.
INSERT INTO module_items
  (id, module_id, item_type, item_id, position, title, indent, workflow_state)
VALUES
  (995501, 995401, 'Assignment', 995601, 1, 'Modules Module Item', 0, 'active'),
  (995502, 995402, 'Page', 995602, 1, 'Modules Second Module Item', 0, 'active');

-- The content the items point at. An assignment and a page, so the item
-- types are real rows rather than dangling ids.
INSERT INTO pages (id, course_id, title, body, workflow_state, front_page)
VALUES
  (995602, 995101, 'Modules Module Page',
   '<p>The page the module item points at.</p>', 'active', false);

INSERT INTO assignments (id, course_id, title, workflow_state)
VALUES
  (995601, 995101, 'Modules Module Assignment', 'published');

-- Re-base every touched sequence past the sentinel ids so the journey's own
-- inserts (it creates a module) never collide with the fixture.
SELECT setval('users_id_seq',         (SELECT GREATEST(MAX(id), 995013) FROM users));
SELECT setval('accounts_id_seq',      (SELECT GREATEST(MAX(id), 995002) FROM accounts));
SELECT setval('account_users_id_seq', (SELECT GREATEST(MAX(id), 995103) FROM account_users));
SELECT setval('courses_id_seq',       (SELECT GREATEST(MAX(id), 995101) FROM courses));
SELECT setval('enrollments_id_seq',   (SELECT GREATEST(MAX(id), 995202) FROM enrollments));
SELECT setval('modules_id_seq',       (SELECT GREATEST(MAX(id), 995403) FROM modules));
SELECT setval('module_items_id_seq',  (SELECT GREATEST(MAX(id), 995502) FROM module_items));
SELECT setval('pages_id_seq',         (SELECT GREATEST(MAX(id), 995602) FROM pages));
SELECT setval('assignments_id_seq',   (SELECT GREATEST(MAX(id), 995601) FROM assignments));

COMMIT;
