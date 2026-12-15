-- gitlab-runner support is gone (RUN-24): `.gitlab-ci.yml` no longer runs,
-- CI comes from `.forgust/workflows` only, run by Forgust runners.

-- The pipelines `.gitlab-ci.yml` made (a workflow's pipeline names its
-- workflow), with their jobs, reports and coverage: the cascade takes them,
-- and the trigger on ci_job_artifacts queues their artifacts and archived
-- logs for deletion from the blob store.
DELETE FROM ci_pipelines WHERE workflow IS NULL;

-- Child and multi-project pipelines (`trigger:`) and `workflow:auto_cancel`
-- were `.gitlab-ci.yml`'s only (a workflow's pipeline is always canceled
-- the same way, when the project's setting says so); gitlab-runner rewound
-- logs and said its revision.
DROP INDEX IF EXISTS ci_pipelines_upstream_idx;
ALTER TABLE ci_pipelines DROP COLUMN upstream_build_id, DROP COLUMN auto_cancel_on_job_failure, DROP COLUMN auto_cancel;
ALTER TABLE ci_builds DROP COLUMN downstream_pipeline_id, DROP COLUMN trace_rewinds;
ALTER TABLE ci_runner_managers DROP COLUMN revision;

-- Stages were `.gitlab-ci.yml`'s: a workflow's job sits at its depth in
-- `needs` (`stage_idx`), and its stage name was always empty.
ALTER TABLE ci_builds DROP COLUMN stage;

-- The CI configuration path was the `.gitlab-ci.yml` to read.
ALTER TABLE ci_project_settings DROP COLUMN ci_config_path;

-- A runner a gitlab-runner registered goes. One whose token was never used
-- stays: a Forgust runner can still register with it.
DELETE FROM ci_runners r
 WHERE r.runner_type = 'gitlab'
   AND EXISTS (SELECT 1 FROM ci_runner_managers m WHERE m.runner_id = r.id AND m.system_id <> 'forgust-runner');

-- A runner's machine was keyed by gitlab-runner's system id; a Forgust
-- runner is one key, one machine.
DELETE FROM ci_runner_managers WHERE system_id <> 'forgust-runner';
ALTER TABLE ci_runner_managers DROP COLUMN system_id, ADD UNIQUE (runner_id);

-- One kind of runner: registered once it has a key.
ALTER TABLE ci_runners DROP CONSTRAINT ci_runners_forgust_key;
ALTER TABLE ci_runners DROP COLUMN runner_type;
ALTER TABLE ci_runners ADD CONSTRAINT ci_runners_key_registered CHECK ((public_key IS NULL) = (key_registered_at IS NULL));
ALTER TABLE ci_pending_jobs DROP COLUMN runner_type;
