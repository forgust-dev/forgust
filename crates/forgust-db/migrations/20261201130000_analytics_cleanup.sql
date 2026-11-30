-- Analytics: the rules every query shares, once (inlined by the planner, so
-- the indexes still apply), and indexes for the periods they read.

-- Whether a pipeline counts in CI analytics for a kind of ref: never
-- Forgust's own (`is_system_source`) nor a child pipeline; `kind` is `all`,
-- `default` (the default branch), `merge_request`, `tag` or `other` (the
-- other branches).
CREATE FUNCTION analytics_pipeline(source text, tag boolean, merge_request_id bigint, ref text, default_branch text, kind text)
RETURNS boolean LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT NOT is_system_source(source) AND source <> 'parent_pipeline'
       AND CASE kind
             WHEN 'all' THEN true
             WHEN 'tag' THEN tag
             WHEN 'merge_request' THEN merge_request_id IS NOT NULL
             WHEN 'default' THEN NOT tag AND merge_request_id IS NULL AND ref = default_branch
             ELSE NOT tag AND merge_request_id IS NULL AND ref IS DISTINCT FROM default_branch
           END
$$;

-- A pipeline's coverage from its jobs' logs (`coverage:`): the average of its
-- latest jobs that read one.
CREATE FUNCTION pipeline_log_coverage(pipeline bigint) RETURNS double precision
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT avg(coverage) FROM ci_builds WHERE pipeline_id = pipeline AND NOT retried AND coverage IS NOT NULL
$$;

-- health: what was opened, closed and merged in a period
CREATE INDEX issues_project_created_idx ON issues (project_id, created_at);
CREATE INDEX issues_project_closed_idx ON issues (project_id, closed_at) WHERE closed_at IS NOT NULL;
CREATE INDEX merge_requests_project_created_idx ON merge_requests (project_id, created_at);
CREATE INDEX merge_requests_project_merged_idx ON merge_requests (project_id, merged_at) WHERE state = 'merged';
