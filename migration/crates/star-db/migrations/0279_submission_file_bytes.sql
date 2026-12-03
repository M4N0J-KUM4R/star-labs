-- Submission uploads carry their bytes, like Canvas' attachments do.
--
-- Canvas stores a submission upload as an `Attachment` that owns the bytes
-- (`app/models/submission.rb:2312-2318` — `Submission#attachments` reads the
-- `Attachment` records, not a metadata row) and records the digest and the
-- state of those bytes on the attachment itself
-- (`app/models/attachment.rb:1097-1109` — `md5`; `attachment.rb:967-969` —
-- `file_state` "available" once the bytes are in the store).
--
-- The port keeps the metadata of a submission upload in `submission_files`,
-- so that table gets the same byte columns `files` already carries
-- (migration 0268): the key the bytes live under, their MD5 digest and the
-- state of the bytes. Without them a submission upload is a row that says a
-- file exists, and the bytes that were uploaded cannot be found or read back.
--
-- `storage_key` is the port's own column, the same way it is for `files`: the
-- key is recorded so a read never has to guess where the bytes are.

ALTER TABLE submission_files ADD COLUMN IF NOT EXISTS storage_key TEXT;
ALTER TABLE submission_files ADD COLUMN IF NOT EXISTS md5 TEXT;
ALTER TABLE submission_files ADD COLUMN IF NOT EXISTS file_state TEXT NOT NULL DEFAULT 'available';

CREATE INDEX IF NOT EXISTS idx_submission_files_storage_key ON submission_files (storage_key);
