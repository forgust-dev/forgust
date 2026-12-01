-- CI analytics (FOR-41): a project's pipelines, jobs and artifacts over a
-- period, and its line coverage over time.

CREATE INDEX ci_pipelines_project_created_idx ON ci_pipelines (project_id, created_at);
CREATE INDEX ci_builds_project_created_idx ON ci_builds (project_id, created_at);
-- the admin overview's runner wait, over every project
CREATE INDEX ci_builds_created_idx ON ci_builds (created_at);
CREATE INDEX ci_job_artifacts_project_created_idx ON ci_job_artifacts (project_id, created_at);

-- A pipeline's line coverage from its jobs' coverage reports, the files of
-- its latest jobs merged (a line is covered when any job ran it): written
-- when a report is read, so the history needs no pass over every file.
CREATE TABLE ci_pipeline_coverage (
    pipeline_id bigint PRIMARY KEY REFERENCES ci_pipelines (id) ON DELETE CASCADE,
    -- lines the reports say something about
    lines       int    NOT NULL,
    -- of them, those a test ran
    covered     int    NOT NULL,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

INSERT INTO ci_pipeline_coverage (pipeline_id, lines, covered)
SELECT x.pipeline_id, count(*), count(*) FILTER (WHERE x.hit > 0)
  FROM (SELECT f.pipeline_id, f.path, u.line, max(u.hit) AS hit
          FROM ci_build_coverage_files f
          JOIN ci_builds b ON b.id = f.build_id AND NOT b.retried
         CROSS JOIN LATERAL unnest(f.lines, f.hits) AS u(line, hit)
         GROUP BY f.pipeline_id, f.path, u.line) x
 GROUP BY x.pipeline_id;

-- The rules every CI analytics query shares, once (inlined by the planner, so
-- the indexes still apply).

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
