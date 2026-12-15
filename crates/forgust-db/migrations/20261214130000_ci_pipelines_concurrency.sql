-- a workflow's `concurrency` group: one pipeline of it runs at a time, the
-- newest waits until it ends; `concurrency_waits` marks the one waiting (its
-- status `waiting_for_resource`, which a job of a running pipeline waiting
-- for its resource group gives it too)
ALTER TABLE ci_pipelines ADD COLUMN concurrency_group text;
ALTER TABLE ci_pipelines ADD COLUMN concurrency_waits boolean NOT NULL DEFAULT false;
CREATE INDEX ci_pipelines_concurrency_idx ON ci_pipelines (project_id, concurrency_group) WHERE concurrency_group IS NOT NULL;
