-- The Smart View maps on the server, in a job of its own (`map_commit`), not in
-- a pipeline on the instance's runners: no bot, no pipeline, no report to read.

-- What was being mapped in a pipeline is given up: the next commit is mapped on
-- the server. The maps that are ready stay.
DELETE FROM smart_view_maps WHERE state = 'pending';
DROP INDEX smart_view_maps_pipeline_idx;
ALTER TABLE smart_view_maps DROP COLUMN pipeline_id;
-- When its job began: a map waits for the others before it, one at a time, and
-- only its own run is timed.
ALTER TABLE smart_view_maps ADD COLUMN started_at timestamptz;

-- The projects' bots leave their projects, blocked; their accounts stay, for
-- what names them.
DELETE FROM members WHERE user_id IN (SELECT id FROM users WHERE user_type = 'smart_view_bot');
UPDATE users SET state = 'blocked' WHERE user_type = 'smart_view_bot';
ALTER TABLE smart_view_settings DROP COLUMN bot_user_id;

-- The map pipelines go, with their jobs; the trigger on ci_job_artifacts queues
-- their reports and logs for deletion from the blob store.
DELETE FROM ci_pipelines WHERE source = 'smart_view';
ALTER TABLE ci_pipelines DROP CONSTRAINT ci_pipelines_source_check;
ALTER TABLE ci_pipelines ADD CONSTRAINT ci_pipelines_source_check
    CHECK (source IN ('push', 'web', 'api', 'schedule', 'merge_request_event', 'trigger', 'parent_pipeline', 'pipeline', 'renovate', 'security', 'ai_review', 'sbom'));
CREATE OR REPLACE FUNCTION is_system_source(source text) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$ SELECT source IN ('renovate', 'security', 'ai_review', 'sbom') $$;
DROP INDEX ci_pipelines_system_idx;
CREATE INDEX ci_pipelines_system_idx ON ci_pipelines (source, created_at)
    WHERE source IN ('renovate', 'security', 'ai_review', 'sbom');

-- What an administrator set of the jobs' image and runners means nothing now.
UPDATE smart_view_instance SET overrides = overrides - 'image' - 'tags';
