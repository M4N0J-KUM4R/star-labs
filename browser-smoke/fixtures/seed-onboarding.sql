-- Browser-smoke fixture for the onboarding/login journey (lane Q, ledger
-- rows UI-01 and UI-02: "Add role-paired journeys for onboarding/login").
--
-- Idempotent: the sentinel rows are deleted first and re-inserted with explicit
-- sentinel ids (9960xx — a range disjoint from seed.sql's 9900xx and from
-- seed-journey.sql's 9950xx), and every touched sequence is re-based
-- afterwards. Does NOT touch another fixture's rows.
--
-- The accounts are separate on purpose: the port's login rate limiter
-- (migration/crates/star-auth/src/lib.rs:61-123) counts consecutive failures
-- PER EMAIL and a lock lasts 30 minutes, so an account that one step fails
-- against must not be an account another step logs in with. Each account here
-- has exactly one job in the journey.

BEGIN;

-- Children first, for the foreign keys.
DELETE FROM enrollments WHERE user_id IN (996011, 996012, 996013, 996014, 996015)
   OR course_id = 996101;
DELETE FROM courses   WHERE id = 996101;
DELETE FROM users     WHERE id IN (996011, 996012, 996013, 996014, 996015);

-- The password_hash is the same argon2id PHC string the other fixtures use:
-- "SmokeTest-123!" (v=19, m=19456, t=2, p=1 — the parameters
-- star-auth::hash_password produces), so it verifies through the normal login
-- path (star-ui/src/handlers/login.rs:179-182).
--
-- 996011 the teacher  — the actor the journey logs in as first.
-- 996012 the student  — the SAME journey run as the other role (UI-02's
--                       "role-paired" journeys).
-- 996013 the deleted  — workflow_state 'deleted'. Canvas refuses this account
--                       at login (app/controllers/login/canvas_controller.rb:150
--                       -153 -> app/models/user.rb:1238-1240 -> app/models/
--                       pseudonym.rb:379); the port does not, which is the
--                       DENIED-ROLE gap the journey measures.
-- 996014 the lockout  — the account the journey fails against ten times to
--                       reach the rate limiter.
-- 996015 the bad pass — the account the journey fails against once, with the
--                       right email and the wrong password.
INSERT INTO users (id, name, email, password_hash, role, workflow_state) VALUES
  (996011, 'Onboarding Teacher', 'onboarding-teacher@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'teacher', 'registered'),
  (996012, 'Onboarding Student', 'onboarding-student@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student', 'registered'),
  (996013, 'Onboarding Deleted', 'onboarding-deleted@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student', 'deleted'),
  (996014, 'Onboarding Lockout', 'onboarding-lockout@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student', 'registered'),
  (996015, 'Onboarding Bad Pass', 'onboarding-badpass@test.local',
   '$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$IJx+mNaWh2ohMfrjZVCHC6My98jfK4Bqd3fagqJ4JEM',
   'student', 'registered');

-- One course both roles are enrolled in, so the dashboard card the shell
-- renders is the SAME card for both and only the ROLE differs: the teacher's
-- card says TeacherEnrollment and can_manage is true, the student's says
-- StudentEnrollment and can_manage is false (migration/crates/star-dashboard/
-- src/lib.rs:703-711 and :780-781). That difference is what the role-paired
-- half of the journey reads out of the port's own API.
INSERT INTO courses (id, name, course_code, workflow_state) VALUES
  (996101, 'Onboarding Course', 'ONB-101', 'available');

INSERT INTO enrollments (id, user_id, course_id, role) VALUES
  (996201, 996011, 996101, 'teacher'),
  (996202, 996012, 996101, 'student');

-- Re-base every touched sequence past the sentinel ids so a later insert
-- (a registration, a new course) never collides with the fixture.
SELECT setval('users_id_seq',       (SELECT GREATEST(MAX(id), 996015) FROM users));
SELECT setval('courses_id_seq',     (SELECT GREATEST(MAX(id), 996101) FROM courses));
SELECT setval('enrollments_id_seq', (SELECT GREATEST(MAX(id), 996202) FROM enrollments));

COMMIT;
