-- no-transaction
-- The pipelines another one started; also for its deletion (ON DELETE SET
-- NULL). CONCURRENTLY: no write to ci_pipelines waits for it.
CREATE INDEX CONCURRENTLY IF NOT EXISTS ci_pipelines_upstream_idx ON ci_pipelines (upstream_pipeline_id) WHERE upstream_pipeline_id IS NOT NULL;
