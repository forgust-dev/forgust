-- no-transaction
-- The index ci_builds_group_live_idx and ci_builds_group_ended_idx replace;
-- dropped CONCURRENTLY, so that no query on ci_builds waits for it.
DROP INDEX CONCURRENTLY IF EXISTS ci_builds_resource_group_idx;
