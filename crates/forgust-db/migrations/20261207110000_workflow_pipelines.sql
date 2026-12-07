-- Pipelines from .forgust/workflows (ADR-0029): one per workflow, run by
-- Forgust runners only. A .gitlab-ci.yml pipeline has no workflow.
ALTER TABLE ci_pipelines
    ADD COLUMN workflow text,
    ADD COLUMN workflow_file text,
    ADD CONSTRAINT ci_pipelines_workflow CHECK ((workflow IS NULL) = (workflow_file IS NULL));

-- Which type of runner may take a pending job: gitlab-runner claims only
-- `gitlab` jobs, Forgust runners only `forgust` ones.
ALTER TABLE ci_pending_jobs
    ADD COLUMN runner_type text NOT NULL DEFAULT 'gitlab' CHECK (runner_type IN ('gitlab', 'forgust'));
