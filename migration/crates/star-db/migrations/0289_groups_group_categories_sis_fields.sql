-- Migration 0289: the SIS identifiers of groups and group categories, and
-- the root account of an account.
--
-- Canvas renders two SIS keys for a group (`lib/api/v1/group.rb:88-92`):
--
--     hash["sis_group_id"] = group.sis_source_id if group.root_account.grants_any_right?(user, session, :read_sis, :manage_sis)
--     hash["sis_import_id"] = group.sis_batch_id  if group.root_account.grants_right?(user, session, :manage_sis)
--
-- and the same two for a group category (`lib/api/v1/group_category.rb:55-62`):
--
--     hash["sis_group_category_id"] = group_category.sis_source_id if ...
--     hash["sis_import_id"]          = group_category.sis_batch_id  if ...
--
-- The port had nowhere to keep them, so it could not answer the keys at all.
-- The columns stay NULL until a SIS import writes them, which is exactly what
-- Canvas answers for a group that was never imported.
--
-- `accounts.root_account_id` is Canvas' own column (`app/models/account.rb:854-862`):
-- `root_account_id` 0 means the account is its own root, and
-- `Account#root_account` (`app/models/account.rb:868-872`) then returns the
-- account itself. The port used to guess the root from the parent chain, which
-- is a different answer whenever the column disagrees with the chain. The
-- default of 0 is what Canvas' boot seed gives every account
-- (`docs/knowledge/traps/canvas-root-account.md`).

ALTER TABLE groups
    ADD COLUMN IF NOT EXISTS sis_source_id BIGINT,
    ADD COLUMN IF NOT EXISTS sis_batch_id BIGINT;

ALTER TABLE group_categories
    ADD COLUMN IF NOT EXISTS sis_source_id BIGINT,
    ADD COLUMN IF NOT EXISTS sis_batch_id BIGINT;

ALTER TABLE accounts
    ADD COLUMN IF NOT EXISTS root_account_id BIGINT NOT NULL DEFAULT 0;
