-- a schedule a workflow file declares (`on: schedule`) on the default
-- branch, kept in step with it; NULL for one made in the UI
ALTER TABLE ci_pipeline_schedules ADD COLUMN workflow_file text;
CREATE UNIQUE INDEX ci_pipeline_schedules_file_idx ON ci_pipeline_schedules (project_id, workflow_file, cron, cron_timezone)
    WHERE workflow_file IS NOT NULL;
