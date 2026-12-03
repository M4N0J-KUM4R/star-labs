-- The freshness ledger: one row per scope, written only by the refresh that
-- mirrors the covered rows.
--
-- The port's database is a SEPARATE COPY of the Canvas database: there is no
-- replication, no sync job and no watermark, so a copy that has fallen behind
-- over-grants. A revoked enrollment is still an enrollment, and the listing
-- still hands out the course row the source of truth took away.
--
-- The pilot edge answers that with this table. The refresh that mirrors the
-- covered rows advances `generation` in the SAME transaction as its final
-- commit, so a crash can never leave a fresh generation over stale rows, and
-- the edge refuses to answer from the port's copy unless this row says the
-- copy is fresh.
--
--   scope       the freshness scope; one row per scope
--   generation  a counter that advances once per successful refresh
--   applied_at  when the mirrored rows were committed
--   state       'ok' | 'failed'
--   source_id   provenance of the source (non-empty)
--
-- `state` is 'ok' only when the last refresh committed its rows. A refresh
-- that failed records 'failed' instead, so the edge reports the failure
-- rather than waiting for the bound to expire.
CREATE TABLE IF NOT EXISTS sync_generations (
    scope       TEXT PRIMARY KEY,
    generation  BIGINT NOT NULL,
    applied_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    state       TEXT NOT NULL DEFAULT 'ok',
    source_id   TEXT NOT NULL
);
