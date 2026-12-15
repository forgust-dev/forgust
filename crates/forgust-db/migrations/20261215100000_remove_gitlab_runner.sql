-- gitlab-runner support is gone (RUN-24): `.gitlab-ci.yml` no longer runs,
-- CI comes from `.forgust/workflows` only, run by Forgust runners.

-- Child and multi-project pipelines (`trigger:`) and `workflow:auto_cancel`
-- were `.gitlab-ci.yml`'s only (a workflow's pipeline is always canceled the
-- same way, when the project's setting says so); gitlab-runner rewound logs
-- and said its revision. Dropped first: the pipeline links' foreign keys
-- have no index, and would scan ci_builds for each pipeline deleted below.
DROP INDEX IF EXISTS ci_pipelines_upstream_idx;
ALTER TABLE ci_pipelines DROP COLUMN upstream_build_id, DROP COLUMN auto_cancel_on_job_failure, DROP COLUMN auto_cancel;
ALTER TABLE ci_builds DROP COLUMN downstream_pipeline_id, DROP COLUMN trace_rewinds;
ALTER TABLE ci_runner_managers DROP COLUMN revision;

-- What points at a job or a pipeline, indexed: each job or pipeline deleted
-- (here, and when artifacts and pipelines expire) looks these up.
CREATE INDEX IF NOT EXISTS environments_stop_build_idx ON environments (stop_build_id) WHERE stop_build_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS pages_deployments_build_idx ON pages_deployments (build_id);
CREATE INDEX IF NOT EXISTS ai_review_runs_build_idx ON ai_review_runs (build_id) WHERE build_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS ci_runner_uploads_build_idx ON ci_runner_uploads (build_id);
CREATE INDEX IF NOT EXISTS security_findings_first_pipeline_idx ON security_findings (first_pipeline_id) WHERE first_pipeline_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS security_findings_last_pipeline_idx ON security_findings (last_pipeline_id) WHERE last_pipeline_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS security_finding_events_pipeline_idx ON security_finding_events (pipeline_id) WHERE pipeline_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS ci_pipeline_schedules_last_pipeline_idx ON ci_pipeline_schedules (last_pipeline_id) WHERE last_pipeline_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS renovate_settings_last_pipeline_idx ON renovate_settings (last_pipeline_id) WHERE last_pipeline_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS security_scanning_settings_last_pipeline_idx ON security_scanning_settings (last_pipeline_id) WHERE last_pipeline_id IS NOT NULL;

-- Forgust's own pipelines (Renovate, scans, AI review, SBOMs, the Smart
-- View) from before they were workflows stay, with what hangs on them (an
-- MR's reviews, the findings' history): named as the workflows Forgust
-- writes now, those that never ended canceled (no runner takes their jobs).
DELETE FROM ci_pending_jobs q
 USING ci_builds b, ci_pipelines p
 WHERE b.id = q.build_id AND p.id = b.pipeline_id AND p.workflow IS NULL AND is_system_source(p.source);
UPDATE ci_builds b SET status = 'canceled', finished_at = coalesce(b.finished_at, now()), updated_at = now()
  FROM ci_pipelines p
 WHERE p.id = b.pipeline_id AND p.workflow IS NULL AND is_system_source(p.source)
   AND b.status NOT IN ('success', 'failed', 'canceled', 'skipped');
UPDATE ci_pipelines
   SET workflow = CASE source WHEN 'renovate' THEN 'Renovate' WHEN 'security' THEN 'Security scanning'
                              WHEN 'ai_review' THEN 'AI review' WHEN 'sbom' THEN 'SBOM'
                              WHEN 'smart_view' THEN 'Smart view' ELSE source END,
       workflow_file = '',
       status = CASE WHEN status IN ('success', 'failed', 'canceled', 'skipped') THEN status ELSE 'canceled' END,
       finished_at = coalesce(finished_at, now()),
       updated_at = now()
 WHERE workflow IS NULL AND is_system_source(source);

-- The pipelines `.gitlab-ci.yml` made (a workflow's pipeline names its
-- workflow), with their jobs, reports and coverage: the cascade takes them,
-- and the trigger on ci_job_artifacts queues their artifacts and archived
-- logs for deletion from the blob store.
DELETE FROM ci_pipelines WHERE workflow IS NULL;
ALTER TABLE ci_pipelines ALTER COLUMN workflow SET NOT NULL, ALTER COLUMN workflow_file SET NOT NULL;

-- A job waits for its `needs` only (a job without them waited for the stages
-- before it): the kept pipelines' jobs have all ended.
UPDATE ci_builds SET needs = '{}' WHERE needs IS NULL;
ALTER TABLE ci_builds ALTER COLUMN needs SET DEFAULT '{}', ALTER COLUMN needs SET NOT NULL;

-- Stages were `.gitlab-ci.yml`'s: a workflow's job sits at its depth in
-- `needs` (the pipeline graph's column), and its stage name was always empty.
ALTER TABLE ci_builds DROP COLUMN stage;
ALTER TABLE ci_builds RENAME COLUMN stage_idx TO depth;
COMMENT ON COLUMN ci_builds.depth IS 'How many jobs deep in `needs` (0: needs none): the pipeline graph''s column';

-- A schedule made in the UI was made for `.gitlab-ci.yml`; one now runs the
-- `on: manual` workflows, which may deploy: off, until its owner turns it
-- on again for them.
UPDATE ci_pipeline_schedules SET active = false WHERE workflow_file IS NULL AND active;

-- A variable's `raw` (no `$VAR` expansion in its value) was gitlab-runner's:
-- a Forgust runner passes every value as written.
ALTER TABLE ci_variables DROP COLUMN raw;

-- The CI configuration path was the `.gitlab-ci.yml` to read.
ALTER TABLE ci_project_settings DROP COLUMN ci_config_path;

-- A runner a gitlab-runner registered goes. One whose token was never used
-- stays: a Forgust runner can still register with it.
DELETE FROM ci_runners r
 WHERE r.runner_type = 'gitlab'
   AND EXISTS (SELECT 1 FROM ci_runner_managers m WHERE m.runner_id = r.id AND m.system_id <> 'forgust-runner');

-- A runner's machines (gitlab-runner's "managers") were keyed by
-- gitlab-runner's system id; a Forgust runner is one key, one machine: its
-- row, keyed by the runner (a job's runner says which machine ran it).
DELETE FROM ci_runner_managers WHERE system_id <> 'forgust-runner';
ALTER TABLE ci_builds DROP COLUMN runner_manager_id;
ALTER TABLE ci_runner_managers DROP COLUMN system_id, DROP COLUMN id, ADD PRIMARY KEY (runner_id);
ALTER TABLE ci_runner_managers RENAME TO ci_runner_machines;

-- One kind of runner: registered once it has a key.
ALTER TABLE ci_runners DROP CONSTRAINT ci_runners_forgust_key;
ALTER TABLE ci_runners DROP COLUMN runner_type;
ALTER TABLE ci_runners ADD CONSTRAINT ci_runners_key_registered CHECK ((public_key IS NULL) = (key_registered_at IS NULL));
ALTER TABLE ci_pending_jobs DROP COLUMN runner_type;

-- Starting a downstream pipeline was a task of its own: any still queued has
-- no handler now (the queue's schema exists once the worker has started).
DO $$
BEGIN
    IF to_regclass('graphile_worker._private_jobs') IS NOT NULL THEN
        DELETE FROM graphile_worker._private_jobs
         WHERE task_id IN (SELECT id FROM graphile_worker._private_tasks WHERE identifier = 'start_bridge');
    END IF;
END $$;
