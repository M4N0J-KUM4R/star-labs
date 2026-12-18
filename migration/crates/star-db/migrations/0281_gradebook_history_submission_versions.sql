-- Migration 0281: the writer for the gradebook history's source tables.
--
-- Canvas' `gradebook_history_api` reads two different things:
--
--   * `days`, `day_details` and `submissions` read the `submissions` table
--     (`canvas-src/lib/api/v1/gradebook_history.rb:141-165`,
--     `submissions_set`), and
--   * `feed` reads the `submission_versions` index and the `versions`
--     snapshots (`canvas-src/app/controllers/gradebook_history_api_controller.rb:294-312`).
--
-- The port had both tables (migration 0225) but nothing ever wrote them, so
-- the routes answered from the port's own `grade_change_events` audit trail
-- instead -- a different table with different rows, which is why `feed` could
-- not answer the question the route exists for.
--
-- Canvas writes the version index from the `Submission` model:
--
--   canvas-src/app/models/submission.rb:562-566
--       simply_versioned explicit: true,
--                    when: ->(model) { model.new_version_needed? },
--                    on_create: ->(_model, version) { SubmissionVersion.index_version(version) }
--
--   canvas-src/app/models/submission_version.rb:36-39
--       def index_version(version)
--         attributes = extract_version_attributes(version)
--         SubmissionVersion.create(attributes) if attributes
--       end
--
-- `canvas-src/gems/plugins/simply_versioned/lib/simply_versioned.rb:250-272`
-- creates a NEW `versions` row for every save that changes the submission,
-- and the `on_create` callback fires for every new row -- so every version
-- gets an index row. A grading is such a save: Canvas' grading paths run
-- inside `with_versioning(explicit: true)`
-- (`canvas-src/app/controllers/submissions_api_controller.rb:993`,
-- `canvas-src/app/models/abstract_assignment.rb:2569`), which takes the
-- "create a new version" branch. A save that changes nothing worth
-- versioning refreshes the current version in place instead ("explicit
-- versioning keeps the last version up to date") and adds no index row.
--
-- The port mirrors that rule with a trigger on `submissions`:
--
--   * INSERT  -> version 1 plus one index row;
--   * UPDATE that changes the grade of an already graded submission -> a NEW
--     version plus a NEW index row (Canvas' grading paths ask for explicit
--     versioning once a submission has been graded before);
--   * any other meaningful UPDATE -> the current version's snapshot is
--     refreshed in place, no new index row.
--
-- The first grade of a submission therefore refreshes version 1 in place,
-- and only a re-grade adds a version. That is Canvas' behaviour, observed on
-- the pinned oracle: grading a fresh submission left one `versions` row and
-- one `submission_versions` row, and re-grading it added a second of each.
-- Canvas' `grade_student` asks for explicit versioning only when the
-- submission was graded before
-- (`canvas-src/app/models/abstract_assignment.rb:2569`), and `explicit:
-- true` keeps the last version up to date otherwise
-- (`canvas-src/gems/plugins/simply_versioned/lib/simply_versioned.rb:259-262`).
--
-- The trigger lives in the schema rather than in a route because the port
-- creates and grades submissions in several crates (`star-assignments`,
-- `star-ui`, `star-graphql`, `star-lti`); the database is the one place
-- every one of those writes passes through, and it is the same place
-- Canvas' model callback fires from.
--
-- The snapshot is stored as JSON in `versions.yaml`: the port renders the
-- snapshot itself and never needs Ruby's YAML, but the column keeps
-- Canvas' name and shape so the two schemas stay comparable.

-- ---------------------------------------------------------------------------
-- The writer
-- ---------------------------------------------------------------------------

CREATE OR REPLACE FUNCTION star_audit_write_submission_version() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    v_course_id    bigint;
    v_root_account bigint;
    v_version_id   bigint;
    v_number       integer;
    v_snapshot     text;
    v_was_graded   boolean;
    v_grade_changed boolean;
BEGIN
    SELECT a.course_id, c.root_account_id
      INTO v_course_id, v_root_account
      FROM assignments a
      JOIN courses c ON c.id = a.course_id
     WHERE a.id = NEW.assignment_id;

    v_snapshot := to_jsonb(NEW)::text;

    IF TG_OP = 'UPDATE' THEN
        -- Canvas only versions a save that changes something worth
        -- versioning (`new_version_needed?`,
        -- `canvas-src/app/models/submission.rb:572-582`); the columns it
        -- excludes are listed there.
        IF (to_jsonb(NEW) - ARRAY['updated_at', 'posted_at', 'processed',
                                   'grade_matches_current_submission',
                                   'published_score', 'published_grade',
                                   'lti_id'])
           IS NOT DISTINCT FROM
           (to_jsonb(OLD) - ARRAY['updated_at', 'posted_at', 'processed',
                                   'grade_matches_current_submission',
                                   'published_score', 'published_grade',
                                   'lti_id']) THEN
            RETURN NEW;
        END IF;

        -- Canvas' `previously_graded`
        -- (`canvas-src/app/models/abstract_assignment.rb:2511`): the
        -- submission already carries a grade, a grader and a grading time.
        --
        -- Canvas reads the grade string there; the port's grading paths do
        -- not all write one (some write only the score), so the port treats
        -- a recorded score as a grade as well.
        v_was_graded := (
            (OLD.grade IS NOT NULL AND OLD.grade <> '')
            OR OLD.score IS NOT NULL
            OR OLD.excused IS TRUE
        ) AND OLD.grader_id IS NOT NULL AND OLD.graded_at IS NOT NULL;

        -- A change of the grade of an already graded submission is a new
        -- version and a new index row.
        v_grade_changed := NEW.score IS DISTINCT FROM OLD.score
            OR NEW.grade IS DISTINCT FROM OLD.grade
            OR NEW.excused IS DISTINCT FROM OLD.excused;

        IF NOT (v_was_graded AND v_grade_changed) THEN
            -- Everything else keeps the last version up to date, which is
            -- what Canvas' `explicit: true` versioning does.
            UPDATE versions
               SET yaml = v_snapshot,
                   created_at = NEW.updated_at
             WHERE id = (SELECT v.id
                           FROM versions v
                          WHERE v.versionable_type = 'Submission'
                            AND v.versionable_id = NEW.id
                          ORDER BY v.number DESC, v.id DESC
                          LIMIT 1);
            RETURN NEW;
        END IF;

        SELECT COALESCE(MAX(v.number), 0) + 1
          INTO v_number
          FROM versions v
         WHERE v.versionable_type = 'Submission'
           AND v.versionable_id = NEW.id;
    ELSE
        -- A submission that already has a version keeps it: the row is a
        -- restore of an existing submission, not a new one.
        IF EXISTS (SELECT 1
                     FROM versions v
                    WHERE v.versionable_type = 'Submission'
                      AND v.versionable_id = NEW.id) THEN
            RETURN NEW;
        END IF;
        v_number := 1;
    END IF;

    INSERT INTO versions (versionable_id, versionable_type, number, yaml, created_at)
    VALUES (NEW.id, 'Submission', v_number, v_snapshot, NEW.updated_at)
    RETURNING id INTO v_version_id;

    INSERT INTO submission_versions
        (context_id, context_type, version_id, user_id, assignment_id,
         root_account_id, created_at, updated_at)
    VALUES (v_course_id, 'Course', v_version_id, NEW.user_id, NEW.assignment_id,
            v_root_account, NEW.updated_at, NEW.updated_at);

    RETURN NEW;
END;
$$;

-- The trigger is installed conditionally so the migration can be re-applied
-- by hand without failing on the trigger that is already there.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger WHERE tgname = 'star_audit_submission_version_write'
    ) THEN
        CREATE TRIGGER star_audit_submission_version_write
        AFTER INSERT OR UPDATE ON submissions
        FOR EACH ROW EXECUTE FUNCTION star_audit_write_submission_version();
    END IF;
END $$;

-- ---------------------------------------------------------------------------
-- The backfill
--
-- Restartable and idempotent: it only writes what is missing, so it can be
-- re-run after an interrupted run without doubling the rows. The trigger
-- above is installed first, so a submission inserted while the backfill runs
-- is already versioned and the backfill skips it.
-- ---------------------------------------------------------------------------

INSERT INTO versions (versionable_id, versionable_type, number, yaml, created_at)
SELECT s.id, 'Submission', 1, to_jsonb(s)::text, s.updated_at
  FROM submissions s
 WHERE NOT EXISTS (SELECT 1
                     FROM versions v
                    WHERE v.versionable_type = 'Submission'
                      AND v.versionable_id = s.id);

INSERT INTO submission_versions
    (context_id, context_type, version_id, user_id, assignment_id,
     root_account_id, created_at, updated_at)
SELECT a.course_id, 'Course', v.id, s.user_id, s.assignment_id, c.root_account_id,
       s.updated_at, s.updated_at
  FROM versions v
  JOIN submissions s ON s.id = v.versionable_id
  JOIN assignments a ON a.id = s.assignment_id
  JOIN courses c ON c.id = a.course_id
 WHERE v.versionable_type = 'Submission'
   AND NOT EXISTS (SELECT 1
                     FROM submission_versions sv
                    WHERE sv.version_id = v.id);

-- ---------------------------------------------------------------------------
-- The indexes the history routes read through
-- ---------------------------------------------------------------------------

CREATE INDEX IF NOT EXISTS idx_versions_versionable
    ON versions(versionable_type, versionable_id, number);

CREATE INDEX IF NOT EXISTS idx_submission_versions_context
    ON submission_versions(context_type, context_id, version_id);

CREATE INDEX IF NOT EXISTS idx_submission_versions_assignment
    ON submission_versions(context_type, context_id, assignment_id);

CREATE INDEX IF NOT EXISTS idx_submission_versions_user
    ON submission_versions(context_type, context_id, user_id);
