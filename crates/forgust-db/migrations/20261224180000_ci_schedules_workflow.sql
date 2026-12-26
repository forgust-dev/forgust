-- the workflow file a schedule made in the UI runs; NULL: every one that runs
-- by hand, as before. (workflow_file is the file that declares a schedule.)
ALTER TABLE ci_pipeline_schedules ADD COLUMN workflow text;
