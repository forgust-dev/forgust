-- The job timeout and the clone depth were gitlab-runner's defaults: a
-- workflow sets its jobs' `timeout` and `checkout: { depth }`.
ALTER TABLE ci_project_settings
    DROP COLUMN default_timeout_secs,
    DROP COLUMN default_git_depth;
