-- Migration 0294: the rubric flags the port's table still lacked.
--
-- Canvas' `rubrics` table carries these columns
-- (`canvas-src/db/migrate/20101210192618_init_canvas_db.rb:4555-4577`), and
-- the API answers seven of them
-- (`API_ALLOWED_RUBRIC_OUTPUT_FIELDS`,
-- `canvas-src/lib/api/v1/rubric.rb:27-43`):
--
--     reusable, public, read_only, free_form_criterion_comments,
--     hide_score_total, rating_order, button_display
--
-- Migration 0231 already added `reusable`, `public`,
-- `free_form_criterion_comments` and `hide_score_total`; this one adds the
-- three that were missing: `read_only`, `rating_order` and `button_display`.
-- The `IF NOT EXISTS` keeps the whole statement idempotent.
--
-- The column types are Canvas' own, with Canvas' own defaults, because the
-- recorded answers carry the DEFAULTS (`reusable` false, `public` false,
-- `read_only` false, `free_form_criterion_comments` null,
-- `hide_score_total` null, `rating_order` "descending", `button_display`
-- "numeric") — `free_form_criterion_comments` and `hide_score_total` have
-- NO default in Canvas, so a row that does not set them carries NULL.
--
-- The eighth field the API answers, `data`, holds the rubric's criteria as
-- JSON. The port keeps the criteria normalized (`rubric_criteria` and
-- `rubric_ratings`), so the port renders `data` from those tables and does
-- not need the column.
--
-- Additive only.

ALTER TABLE rubrics
    ADD COLUMN IF NOT EXISTS reusable BOOLEAN DEFAULT false,
    ADD COLUMN IF NOT EXISTS "public" BOOLEAN DEFAULT false,
    ADD COLUMN IF NOT EXISTS read_only BOOLEAN DEFAULT false,
    ADD COLUMN IF NOT EXISTS free_form_criterion_comments BOOLEAN,
    ADD COLUMN IF NOT EXISTS hide_score_total BOOLEAN,
    ADD COLUMN IF NOT EXISTS rating_order TEXT NOT NULL DEFAULT 'descending',
    ADD COLUMN IF NOT EXISTS button_display TEXT NOT NULL DEFAULT 'numeric';
