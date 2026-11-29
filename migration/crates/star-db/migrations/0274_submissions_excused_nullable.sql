-- Migration 0274: submissions.excused is nullable, like Canvas'.
--
-- Canvas' schema declares the column as a plain nullable boolean
-- (`t.boolean "excused"`, db/migrate/*_create_submissions.rb), and the model
-- treats "never excused" as a state of its own: the grading scopes read
-- `excused IS NOT TRUE` rather than `excused = false`
-- (`app/models/submission.rb:279`, `:311`, `:324`, `:402`). The recorded
-- corpus answers `excused: null` for a submission that was never excused
-- (`lib/api/v1/submission.rb:222` serialises the raw column), so the port
-- cannot express the Canvas answer while the column is NOT NULL.
--
-- Migration 0060 declared the column `BOOLEAN NOT NULL DEFAULT FALSE`.
-- Dropping the NOT NULL keeps the DEFAULT, so a row that never mentions
-- `excused` still reads false; only a row that writes NULL can now do so.
-- No data is rewritten and no column is dropped, so this is additive.

ALTER TABLE submissions ALTER COLUMN excused DROP NOT NULL;
