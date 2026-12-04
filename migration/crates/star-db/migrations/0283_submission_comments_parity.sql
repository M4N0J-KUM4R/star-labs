-- Migration 0283: Canvas parity for submission comments and comment uploads.
--
-- Migration 0077 recorded the old contract in its header: "star-lms records
-- metadata only: no binary upload / storage handling" and "DELETE ... —
-- soft-delete a comment". Both are no longer true:
--
-- * the comment upload now keeps the bytes of the file it was given and
--   records their MD5, the way Canvas' attachment does
--   (`gems/attachment_fu/lib/attachment_fu.rb:377,394` — the local file store
--   digests the bytes it stored), and
-- * a comment delete now removes the row, the way Canvas' `destroy!` does
--   (`app/models/submission_comment.rb` has no soft-delete; the model only
--   hangs the read-state and audit hooks off `after_destroy`).
--
-- Canvas' `submission_comments` carries three columns the port's table does
-- not, and every one of them is observable:
--
-- - `draft` — `app/models/submission_comment.rb:217` grants the author the
--   right to update and delete **their own draft** comment, and only that.
--   Without the column the port cannot tell a draft from a published
--   comment, so it cannot reproduce Canvas' policy: an author may delete a
--   draft of their own, and a grader may delete anyone's feedback.
-- - `attempt` — `lib/api/v1/submission_comment.rb:41` returns it in
--   `submission_comment_json`, so the port's comment JSON is missing a key
--   Canvas answers with.
-- - `author_name` — Canvas denormalizes the author's name onto the comment
--   row, and `submission_comment_json` returns that column rather than a
--   join with the user. The port reads the column and falls back to the
--   user's name when it is empty.
-- - `anonymous` — `SubmissionComment#can_read_author?`
--   (`app/models/submission_comment.rb:334-343`) hides the author of an
--   anonymous comment from everyone but its author and the graders, so the
--   flag decides whether the comment JSON carries the `author` object at
--   all.
--
-- The comment attachment carries the bytes of the uploaded file. Canvas
-- keeps them on the `Attachment` row and records their digest — the MD5 of
-- the bytes it stored
-- (`gems/attachment_fu/lib/attachment_fu.rb:377,394`; the S3 path takes the
-- etag, `app/models/attachment.rb:651`, and the InstFS path the sha512 the
-- client sent, `app/controllers/files_controller.rb:1166`) — so a file
-- uploaded through the port and the same file uploaded through Canvas carry
-- the same checksum. The port's comment upload stores the bytes in the same
-- object store every other upload uses (`star-storage`).

ALTER TABLE submission_comments
    ADD COLUMN IF NOT EXISTS draft BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS attempt INTEGER,
    ADD COLUMN IF NOT EXISTS author_name TEXT,
    ADD COLUMN IF NOT EXISTS anonymous BOOLEAN NOT NULL DEFAULT false;

ALTER TABLE submission_comment_attachments
    ADD COLUMN IF NOT EXISTS storage_key TEXT,
    ADD COLUMN IF NOT EXISTS md5 TEXT,
    ADD COLUMN IF NOT EXISTS file_state TEXT NOT NULL DEFAULT 'available';

-- The bytes live under their key; a lookup by the comment finds them.
CREATE INDEX IF NOT EXISTS idx_submission_comment_attachments_storage_key
    ON submission_comment_attachments (storage_key);
