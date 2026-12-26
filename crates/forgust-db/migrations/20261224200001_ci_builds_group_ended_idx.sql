-- no-transaction
-- The jobs of a `concurrency` group that ended since a given time; with
-- ci_builds_group_live_idx it replaces ci_builds_resource_group_idx.
CREATE INDEX CONCURRENTLY IF NOT EXISTS ci_builds_group_ended_idx ON ci_builds (project_id, resource_group, finished_at) WHERE resource_group IS NOT NULL;
