-- Asked to merge "when the pipeline succeeds" (GitLab's API, an assistant): a pipeline that fails
-- cancels it, whether or not the project requires one.
ALTER TABLE merge_requests ADD COLUMN auto_merge_needs_pipeline boolean NOT NULL DEFAULT false;
