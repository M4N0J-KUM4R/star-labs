-- Migration 0275: discussion rating columns (Canvas parity).
--
-- Canvas `discussion_topics` carries the rating toggle the entry-rate right
-- resolves through (`app/models/discussion_topic.rb:1504`):
--
--   given { allow_rating && (!only_graders_can_rate || manage_grades) }
--   can :rate
--
-- and the columns default to false
-- (`db/migrate/20101210192618_init_canvas_db.rb:2193`:
-- `t.boolean :allow_rating, default: false, null: false`). The port needs
-- them so `POST .../entries/:entry_id/rating` can ask the topic whether
-- rating is allowed at all: the recorded corpus answers 403 for a topic
-- with the default (false) value, which the port cannot express without
-- the column.

ALTER TABLE discussion_topics
    ADD COLUMN IF NOT EXISTS allow_rating BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS only_graders_can_rate BOOLEAN NOT NULL DEFAULT false;
