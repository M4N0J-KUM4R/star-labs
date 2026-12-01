-- Migration 0276: schema-agnostic trigram indexes on pseudonyms.
--
-- 0226 created the pseudonyms trigram indexes with a hardcoded
-- `public.gin_trgm_ops` operator class. That reference breaks on any
-- instance that keeps its extensions in another schema — Supabase puts
-- pg_trgm in `extensions`, so `CREATE EXTENSION IF NOT EXISTS pg_trgm`
-- (0223) lands there and `public.gin_trgm_ops` does not resolve:
--
--   ERROR: operator class "public.gin_trgm_ops" does not exist for
--   access method "gin"   (0226:559-561, nightly Supabase lane)
--
-- which made `migration_state.py` exit 3 and the Supabase compatibility
-- shards "skip" instead of proving anything — the exact gap this branch
-- closes. 0226 is never edited (protocol #20: a migration file is never
-- edited after it is added); this migration replaces the three broken
-- indexes with definitions that resolve the opclass schema at runtime.
--
-- The index expression is unchanged (`lower(<column>)`), so query plans
-- are identical; only the opclass binding is portable: it resolves to
-- whichever schema actually holds the pg_trgm extension on THIS
-- instance, instead of assuming `public`.
--
-- Additive only: no table DROP, no TRUNCATE; the DROP INDEX IF EXISTS
-- below only removes the three gin indexes whose opclass this migration
-- replaces, each immediately re-created in the same file.

-- The extension, created by 0223 wherever this instance keeps extensions.
CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- The schema that actually holds pg_trgm on this instance.
DO $$
DECLARE
    ext_schema text;
BEGIN
    SELECT n.nspname INTO ext_schema
    FROM pg_extension pe
    JOIN pg_namespace n ON n.oid = pe.extnamespace
    WHERE pe.extname = 'pg_trgm';

    DROP INDEX IF EXISTS index_gin_trgm_pseudonyms_sis_user_id;
    DROP INDEX IF EXISTS index_gin_trgm_pseudonyms_unique_id;
    DROP INDEX IF EXISTS index_gin_trgm_pseudonyms_integration_id;

    EXECUTE format(
        'CREATE INDEX IF NOT EXISTS index_gin_trgm_pseudonyms_sis_user_id
             ON pseudonyms USING gin (lower(sis_user_id) %I.gin_trgm_ops)',
        ext_schema);
    EXECUTE format(
        'CREATE INDEX IF NOT EXISTS index_gin_trgm_pseudonyms_unique_id
             ON pseudonyms USING gin (lower(unique_id) %I.gin_trgm_ops)',
        ext_schema);
    EXECUTE format(
        'CREATE INDEX IF NOT EXISTS index_gin_trgm_pseudonyms_integration_id
             ON pseudonyms USING gin (lower(integration_id) %I.gin_trgm_ops)',
        ext_schema);
END $$;
