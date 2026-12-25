-- Migration 0290: the status columns of a submission.
--
-- Canvas' `submissions` table carries three status columns the port's table
-- did not have, so the port could neither store nor answer them:
--
-- * `sticker` — the sticker a teacher puts on a submission. Canvas SENDS it
--   (`SUBMISSION_JSON_FIELDS`, `canvas-src/lib/api/v1/submission.rb:216-241`)
--   and READS it in the update action
--   (`canvas-src/app/controllers/submissions_api_controller.rb:963-990`).
-- * `custom_grade_status_id` — the custom grade status a teacher picked
--   (`canvas-src/app/models/submission.rb:144`). Canvas sends it in the same
--   list and writes it in the same block.
-- * `seconds_late_override` — the seconds-late a teacher overrides
--   (`canvas-src/app/controllers/submissions_api_controller.rb:985-987`).
--   Canvas WRITES it and does NOT send it, so it is a write-only column here
--   as well.
--
-- The types are Canvas' own (`migration/parity/canvas_schema_reference.json`):
-- `sticker` is a varchar(255); `custom_grade_status_id` and
-- `seconds_late_override` are bigints. The columns stay NULL for a
-- submission nobody has touched, which is what Canvas answers for one.
--
-- The index and the foreign key are Canvas' own too: Canvas indexes the
-- custom grade status with a partial index
-- (`index_submissions_on_custom_grade_status_id`, WHERE the column IS NOT
-- NULL) and points the column at `custom_grade_statuses`.

ALTER TABLE submissions ADD COLUMN IF NOT EXISTS sticker varchar(255);
ALTER TABLE submissions ADD COLUMN IF NOT EXISTS custom_grade_status_id bigint;
ALTER TABLE submissions ADD COLUMN IF NOT EXISTS seconds_late_override bigint;

CREATE INDEX IF NOT EXISTS index_submissions_on_custom_grade_status_id
    ON submissions (custom_grade_status_id)
    WHERE custom_grade_status_id IS NOT NULL;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
          FROM pg_constraint
         WHERE conname = 'fk_submissions_custom_grade_status_id'
           AND conrelid = 'submissions'::regclass
    ) THEN
        ALTER TABLE submissions
            ADD CONSTRAINT fk_submissions_custom_grade_status_id
            FOREIGN KEY (custom_grade_status_id)
            REFERENCES custom_grade_statuses (id);
    END IF;
END $$;
