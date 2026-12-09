-- no-transaction
-- A runner's latest jobs (its page), newest first; it replaces
-- ci_builds_runner_idx. Built CONCURRENTLY (so outside a transaction, one
-- statement a file): a plain CREATE INDEX holds every write to ci_builds
-- until it is built. IF NOT EXISTS: a migration that fails here runs again on
-- the next start.
CREATE INDEX CONCURRENTLY IF NOT EXISTS ci_builds_runner_recent_idx ON ci_builds (runner_id, id DESC) WHERE runner_id IS NOT NULL;
