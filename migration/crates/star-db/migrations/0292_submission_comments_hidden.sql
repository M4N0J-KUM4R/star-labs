-- Migration 0292: the `hidden` flag on a submission comment.
--
-- Canvas decides who may read a comment with two different rules, and the
-- flag is what separates them:
--
-- * `Submission#comments_excluding_drafts_for`
--   (`canvas-src/app/models/submission.rb:3007-3014`) picks the set: a caller
--   who may read the grade AND is not a student of the course reads
--   `submission_comments` — every comment of the submission, hidden ones
--   included — and everybody else, the student included, reads
--   `visible_submission_comments`.
-- * `visible_submission_comments` (`canvas-src/app/models/submission.rb:150-152`)
--   is `published.visible.for_final_grade`, and `visible` is
--   `where(hidden: false)` (`canvas-src/app/models/submission_comment.rb:87`).
--
-- So a hidden comment is not in the set a student reads, and it IS in the set
-- a grader reads.
--
-- The port had no column for the flag, so it could not answer "may this
-- caller read this comment" and handed every comment to every caller.
--
-- Canvas' own column is `t.boolean :hidden, default: false` — nullable, and
-- false for a row that does not set it
-- (`canvas-src/db/migrate/20101210192618_init_canvas_db.rb:4957`). The port
-- copies that exactly, so a row that carries NULL is excluded from the
-- visible set the way Canvas' `where(hidden: false)` excludes it.
--
-- Additive only.

ALTER TABLE submission_comments
    ADD COLUMN IF NOT EXISTS hidden BOOLEAN DEFAULT false;

-- The grader branch of the rule reads the submission's comments, the student
-- branch reads the visible ones; both filter on the submission.
CREATE INDEX IF NOT EXISTS idx_submission_comments_submission_visible
    ON submission_comments (submission_id)
    WHERE hidden = false;
