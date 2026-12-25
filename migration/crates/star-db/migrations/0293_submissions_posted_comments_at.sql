-- Migration 0293: the `posted_comments_at` column on a submission.
--
-- Canvas keeps TWO posting timestamps on a submission
-- (`canvas-src/db/migrate/20101210192618_init_canvas_db.rb:4887` and
-- `:4902`): `posted_at` (the grade is posted) and `posted_comments_at` (the
-- comments are posted). A grader may post the comments before the grades,
-- and `Submission#comments_posted?` reads both
-- (`canvas-src/app/models/submission.rb:3275-3277`):
--
--     def comments_posted?
--       posted? || posted_comments_at.present?
--     end
--
-- The flag decides whether the comment a bulk grade update writes is HIDDEN
-- (`canvas-src/app/models/submission.rb:3465-3469`):
--
--     hidden: assignment.post_manually? && !submission.comments_posted?
--
-- So without this column the port cannot answer "are the comments of this
-- submission posted?", and a comment that Canvas hides would be handed to the
-- student.
--
-- Additive only, with the type Canvas' own column carries.

ALTER TABLE submissions
    ADD COLUMN IF NOT EXISTS posted_comments_at TIMESTAMP;

-- `Submission#comments_posted?` reads the column on every comment read.
CREATE INDEX IF NOT EXISTS idx_submissions_posted_comments_at
    ON submissions (id)
    WHERE posted_comments_at IS NOT NULL;
