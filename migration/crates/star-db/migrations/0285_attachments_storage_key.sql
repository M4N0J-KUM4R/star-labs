-- 0347: the byte key of an attachment (MIG-04a, migration plan slice 1.5).
--
-- The port keeps the bytes of a course file in the `files` table's
-- `storage_key` column (migration 0268) and the bytes of a submission upload
-- in `submission_files.storage_key` (migration 0279). The `attachments` table
-- — Canvas' table for every attachment, the one `account_reports.attachment_id`
-- and the SIS import's error report point at — had no such column, so a job
-- that writes an attachment could store the bytes but not record where they
-- are.
--
-- `storage_key` is the port's own column, the same way it is for `files`:
-- Canvas derives the key of an attachment's bytes from the attachment id and
-- the file name
-- (`canvas-src/gems/attachment_fu/lib/attachment_fu/backends/file_system_backend.rb:12-22`),
-- and the port's byte store uses the same rule
-- (`migration/crates/star-storage/src/key.rs:75-81`). The column records the
-- key that was used, so the download path does not have to rebuild it.
--
-- Additive only: no DROP, no TRUNCATE, no renumbering of migration numbers.

ALTER TABLE attachments ADD COLUMN IF NOT EXISTS storage_key TEXT;

CREATE INDEX IF NOT EXISTS idx_attachments_storage_key ON attachments (storage_key);
