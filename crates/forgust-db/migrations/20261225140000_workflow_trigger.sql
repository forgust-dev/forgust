-- Workflows that start when another one of their commit ends (`on: workflow`).

-- NOT VALID: the rows there passed a stricter check, no need to read them all
ALTER TABLE ci_pipelines DROP CONSTRAINT ci_pipelines_source_check;
ALTER TABLE ci_pipelines ADD CONSTRAINT ci_pipelines_source_check
    CHECK (source IN ('push', 'web', 'api', 'schedule', 'merge_request_event', 'trigger', 'parent_pipeline', 'pipeline', 'workflow',
                      'renovate', 'security', 'ai_review', 'sbom')) NOT VALID;

-- The pipeline whose end started this one, and how it had ended (`success`,
-- `failure`, `cancelled`): a workflow starts once for each.
ALTER TABLE ci_pipelines ADD COLUMN upstream_pipeline_id bigint REFERENCES ci_pipelines (id) ON DELETE SET NULL;
ALTER TABLE ci_pipelines ADD COLUMN upstream_conclusion text;
-- The first of the pipelines that started one another up to this one; null for
-- one that nothing started. Kept when that one is deleted: it is an order.
ALTER TABLE ci_pipelines ADD COLUMN first_pipeline_id bigint;
-- Whether a workflow of its commit starts when this one ends.
ALTER TABLE ci_pipelines ADD COLUMN followed boolean NOT NULL DEFAULT false;
-- How many of its ends still have to start those workflows: until then, a
-- merge request it passed for isn't ready to merge.
ALTER TABLE ci_pipelines ADD COLUMN follow_ups_due integer NOT NULL DEFAULT 0;
-- Whether it passed, and failed as they could not be started (`yaml_errors` says so).
ALTER TABLE ci_pipelines ADD COLUMN follow_ups_failed boolean NOT NULL DEFAULT false;
-- Whether it tests a merge train's commit (one from before: false, nothing
-- follows it).
ALTER TABLE ci_pipelines ADD COLUMN merge_train boolean NOT NULL DEFAULT false;

-- The rules the queries share, once (inlined by the planner, so the indexes
-- still apply).

-- Whether a pipeline is among a commit's first ones: not Forgust's own
-- (`is_system_source`), nor one that follows another, which may come after a
-- newer commit's, and whose success would hide the failure that started it.
CREATE FUNCTION starts_commit(source text) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$ SELECT NOT is_system_source(source) AND source <> 'workflow' $$;

-- Where a pipeline stands among its ref's, by commit: one that follows an older
-- commit's slow pipeline has a newer id than a newer commit's, not a newer place.
CREATE FUNCTION commit_order(id bigint, first_pipeline_id bigint) RETURNS bigint
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$ SELECT coalesce(first_pipeline_id, id) $$;

-- Whether a pipeline is its branch's or tag's own, not a merge request's (a
-- deleted one's keep their source, not its id).
CREATE FUNCTION is_ref_pipeline(source text, merge_request_id bigint) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$ SELECT source <> 'merge_request_event' AND merge_request_id IS NULL $$;

-- A pipeline's status for a merge: one that passed runs still, until the
-- workflows its end starts have their pipelines.
CREATE FUNCTION merge_status_of(status text, follow_ups_due integer) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT CASE WHEN status = 'success' AND follow_ups_due > 0 THEN 'running' ELSE status END
$$;
