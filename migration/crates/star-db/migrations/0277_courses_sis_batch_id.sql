-- Canvas stores the SIS import batch used to create a course on the course
-- record and exposes it as `sis_import_id` to callers with `manage_sis`.
ALTER TABLE courses ADD COLUMN IF NOT EXISTS sis_batch_id BIGINT;
