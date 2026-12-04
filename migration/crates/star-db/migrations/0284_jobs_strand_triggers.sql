-- 0346: the queue's strand and singleton rules (MIG-04a, migration plan slice 1.5).
--
-- Canvas keeps the jobs of a strand one at a time (or `max_concurrent` at a
-- time) with three PostgreSQL triggers on `delayed_jobs`
-- (canvas-src/db/migrate/20101216224513_create_delayed_jobs.rb:103-243):
--
--   * `delayed_jobs_before_insert_row_tr` — a row that joins a strand that
--     already holds `max_concurrent` eligible rows is NOT next in its strand,
--   * `delayed_jobs_after_delete_row_tr` — when a row leaves the strand the
--     next waiting row of that strand becomes next in its strand,
--   * `delayed_jobs_before_unlock_delete_conflicting_singletons_row_tr` — a
--     singleton has at most one unlocked row.
--
-- The port queues in two tables — Canvas' `delayed_jobs`
-- (0271_delayed_jobs_worker.sql:28-51) and the port's own `jobs`
-- (0033_jobs.sql:18-32 + 0057_jobs_v2.sql:14-30) — and NEITHER table had the
-- triggers. `next_in_strand` was therefore the column default (TRUE) on every
-- row, so a strand never serialized anything: two workers could take two rows
-- of the same strand at the same time, and a singleton could be queued twice.
--
-- This migration ports the three triggers. The port's `jobs` table keeps a
-- finished row (`workflow_state = 'completed'`, 0033_jobs.sql:28-31) where
-- Canvas destroys the row, so the promotion is wired to the row leaving the
-- strand in either way: a delete, or the failure that ends the row.
--
-- The functions are written once and resolve their table from `TG_TABLE_NAME`,
-- so the two queue tables share one implementation and cannot drift apart.
--
-- Additive only: no DROP, no TRUNCATE, no renumbering of migration numbers.

-- ---------------------------------------------------------------------------
-- The advisory-lock key of a strand.
--
-- Canvas (20101216224513_create_delayed_jobs.rb:85-101): half of the MD5 of
-- the strand name, so the lock is small. Collisions are possible and harmless:
-- they only make the lock coarser, which is the old behaviour.
-- ---------------------------------------------------------------------------

CREATE OR REPLACE FUNCTION star_jobs_half_md5_as_bigint(strand varchar) RETURNS bigint AS $$
    DECLARE
      strand_md5 bytea;
    BEGIN
      strand_md5 := decode(md5(strand), 'hex');
      RETURN (CAST(get_byte(strand_md5, 0) AS bigint) << 56) +
             (CAST(get_byte(strand_md5, 1) AS bigint) << 48) +
             (CAST(get_byte(strand_md5, 2) AS bigint) << 40) +
             (CAST(get_byte(strand_md5, 3) AS bigint) << 32) +
             (CAST(get_byte(strand_md5, 4) AS bigint) << 24) +
             (get_byte(strand_md5, 5) << 16) +
             (get_byte(strand_md5, 6) << 8) +
              get_byte(strand_md5, 7);
    END;
$$ LANGUAGE plpgsql;

-- ---------------------------------------------------------------------------
-- Before insert: a row joins a strand that is already full, or a singleton
-- that already has a row, is not next in its strand.
--
-- Canvas (20101216224513_create_delayed_jobs.rb:103-129).
-- ---------------------------------------------------------------------------

CREATE OR REPLACE FUNCTION star_jobs_before_insert_row_tr_fn() RETURNS trigger AS $$
    DECLARE
      tbl text := TG_TABLE_NAME;
      running integer;
    BEGIN
      IF NEW.strand IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(star_jobs_half_md5_as_bigint(NEW.strand));
        EXECUTE format(
          'SELECT count(*) FROM (SELECT 1 FROM %I WHERE strand = $1 AND next_in_strand = true LIMIT $2) s',
          tbl)
          INTO running USING NEW.strand, NEW.max_concurrent;
        IF running >= NEW.max_concurrent THEN
          NEW.next_in_strand := false;
        END IF;
      END IF;

      IF NEW.singleton IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(star_jobs_half_md5_as_bigint(CONCAT('singleton:', NEW.singleton)));
        EXECUTE format('SELECT count(*) FROM %I WHERE singleton = $1', tbl)
          INTO running USING NEW.singleton;
        IF running > 0 THEN
          NEW.next_in_strand := false;
        END IF;
      END IF;

      RETURN NEW;
    END;
$$ LANGUAGE plpgsql;

-- ---------------------------------------------------------------------------
-- After delete / after the row that ended: the next waiting row of the strand
-- becomes next in its strand.
--
-- Canvas (20101216224513_create_delayed_jobs.rb:130-231). The port's
-- `jobs` table keeps the finished row, so the same promotion also runs when a
-- row is failed: the row that failed leaves the strand.
-- ---------------------------------------------------------------------------

CREATE OR REPLACE FUNCTION star_jobs_after_row_leaves_strand_tr_fn() RETURNS trigger AS $$
    DECLARE
      tbl text := TG_TABLE_NAME;
      eligible integer;
      leaving integer;
      room integer;
    BEGIN
      IF OLD.strand IS NULL THEN
        RETURN OLD;
      END IF;

      PERFORM pg_advisory_xact_lock(star_jobs_half_md5_as_bigint(OLD.strand));

      -- How many rows of this strand are eligible right now. A deleted row is
      -- already gone; a failed row is still there but is no longer eligible.
      EXECUTE format(
        'SELECT count(*) FROM (SELECT 1 FROM %I WHERE strand = $1 AND next_in_strand = true LIMIT $2) s',
        tbl)
        INTO eligible USING OLD.strand, OLD.max_concurrent;

      IF TG_OP = 'DELETE' THEN
        leaving := 0;
      ELSE
        leaving := 1;
      END IF;

      room := OLD.max_concurrent - (eligible - leaving);
      IF room <= 0 THEN
        RETURN OLD;
      END IF;

      EXECUTE format(
        'UPDATE %I SET next_in_strand = true WHERE id IN (
           SELECT id FROM %I j2
            WHERE j2.next_in_strand = false
              AND j2.strand = $1
            ORDER BY j2.strand_order_override ASC, j2.id ASC
            LIMIT $2
            FOR UPDATE)',
        tbl, tbl)
        USING OLD.strand, room;

      -- A singleton that waits for a free strand is started when the strand it
      -- waits for has no other row (Canvas: the singleton transition in
      -- 20101216224513_create_delayed_jobs.rb:212-225).
      IF OLD.singleton IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(star_jobs_half_md5_as_bigint(CONCAT('singleton:', OLD.singleton)));
        EXECUTE format(
          'UPDATE %I SET next_in_strand = true WHERE id IN (
             SELECT id FROM %I j2
              WHERE j2.next_in_strand = false
                AND j2.singleton = $1
                AND j2.locked_by IS NULL
                AND (j2.strand IS NULL
                     OR NOT EXISTS (SELECT 1 FROM %I j3
                                     WHERE j3.strand = j2.strand AND j3.id <> j2.id))
              FOR UPDATE)',
          tbl, tbl, tbl)
          USING OLD.singleton;
      END IF;

      RETURN OLD;
    END;
$$ LANGUAGE plpgsql;

-- ---------------------------------------------------------------------------
-- Before unlock: a singleton has at most one unlocked row.
--
-- Canvas (20101216224513_create_delayed_jobs.rb:233-243).
-- ---------------------------------------------------------------------------

CREATE OR REPLACE FUNCTION star_jobs_before_unlock_delete_conflicting_singletons_row_fn() RETURNS trigger AS $$
    BEGIN
      IF OLD.singleton IS NULL THEN
        RETURN NEW;
      END IF;
      EXECUTE format(
        'DELETE FROM %I WHERE id <> $1 AND singleton = $2 AND locked_by IS NULL',
        TG_TABLE_NAME)
        USING OLD.id, OLD.singleton;
      RETURN NEW;
    END;
$$ LANGUAGE plpgsql;

-- ---------------------------------------------------------------------------
-- The triggers on both queue tables.
-- ---------------------------------------------------------------------------

-- `strand_order_override` is Canvas' column (20101216224513_create_delayed_jobs.rb:67)
-- and `delayed_jobs` already carries it (0271_delayed_jobs_worker.sql:49).
ALTER TABLE jobs ADD COLUMN IF NOT EXISTS strand_order_override integer NOT NULL DEFAULT 0;

DROP TRIGGER IF EXISTS star_jobs_before_insert_row_tr ON delayed_jobs;
CREATE TRIGGER star_jobs_before_insert_row_tr
    BEFORE INSERT ON delayed_jobs
    FOR EACH ROW
    WHEN (NEW.strand IS NOT NULL OR NEW.singleton IS NOT NULL)
    EXECUTE PROCEDURE star_jobs_before_insert_row_tr_fn();

DROP TRIGGER IF EXISTS star_jobs_before_insert_row_tr ON jobs;
CREATE TRIGGER star_jobs_before_insert_row_tr
    BEFORE INSERT ON jobs
    FOR EACH ROW
    WHEN (NEW.strand IS NOT NULL OR NEW.singleton IS NOT NULL)
    EXECUTE PROCEDURE star_jobs_before_insert_row_tr_fn();

DROP TRIGGER IF EXISTS star_jobs_after_delete_row_tr ON delayed_jobs;
CREATE TRIGGER star_jobs_after_delete_row_tr
    AFTER DELETE ON delayed_jobs
    FOR EACH ROW
    WHEN (OLD.strand IS NOT NULL AND OLD.next_in_strand = true)
    EXECUTE PROCEDURE star_jobs_after_row_leaves_strand_tr_fn();

DROP TRIGGER IF EXISTS star_jobs_after_delete_row_tr ON jobs;
CREATE TRIGGER star_jobs_after_delete_row_tr
    AFTER DELETE ON jobs
    FOR EACH ROW
    WHEN (OLD.strand IS NOT NULL AND OLD.next_in_strand = true)
    EXECUTE PROCEDURE star_jobs_after_row_leaves_strand_tr_fn();

-- The port's `jobs` table keeps the finished row, so the strand slot is freed
-- when the row fails rather than when it is deleted.
DROP TRIGGER IF EXISTS star_jobs_after_row_failed_tr ON jobs;
CREATE TRIGGER star_jobs_after_row_failed_tr
    AFTER UPDATE ON jobs
    FOR EACH ROW
    WHEN (OLD.strand IS NOT NULL AND OLD.next_in_strand = true
          AND OLD.failed_at IS NULL AND NEW.failed_at IS NOT NULL)
    EXECUTE PROCEDURE star_jobs_after_row_leaves_strand_tr_fn();

DROP TRIGGER IF EXISTS star_jobs_before_unlock_delete_conflicting_singletons_row_tr ON delayed_jobs;
CREATE TRIGGER star_jobs_before_unlock_delete_conflicting_singletons_row_tr
    BEFORE UPDATE ON delayed_jobs
    FOR EACH ROW
    WHEN (OLD.singleton IS NOT NULL AND OLD.singleton = NEW.singleton)
    EXECUTE PROCEDURE star_jobs_before_unlock_delete_conflicting_singletons_row_fn();

DROP TRIGGER IF EXISTS star_jobs_before_unlock_delete_conflicting_singletons_row_tr ON jobs;
CREATE TRIGGER star_jobs_before_unlock_delete_conflicting_singletons_row_tr
    BEFORE UPDATE ON jobs
    FOR EACH ROW
    WHEN (OLD.singleton IS NOT NULL AND OLD.singleton = NEW.singleton)
    EXECUTE PROCEDURE star_jobs_before_unlock_delete_conflicting_singletons_row_fn();
