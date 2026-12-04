-- The history of a replaced file.
--
-- Canvas does not drop the file that an upload overwrites. It marks the
-- replaced attachment deleted and points it at its replacement
-- (`replacement_attachment_id`), so the chain of replacements survives:
--
--   * `app/models/attachment.rb:879-902` — `Attachment#handle_duplicates`
--     with `:overwrite`: `Attachment.where(id: atts).update_all(
--     replacement_attachment_id: id)`, then `a.destroy`.
--   * `app/models/attachment.rb:896-897` — the attachments that pointed at
--     the overwritten file are re-pointed at the new one (at most 50).
--
-- The port's `files` table has no such column, so a replacement dropped the
-- history of the file it replaced.

ALTER TABLE files ADD COLUMN IF NOT EXISTS replacement_attachment_id BIGINT;

CREATE INDEX IF NOT EXISTS idx_files_replacement_attachment_id
    ON files (replacement_attachment_id)
    WHERE replacement_attachment_id IS NOT NULL;
