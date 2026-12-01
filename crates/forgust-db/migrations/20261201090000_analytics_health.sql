-- Analytics (FOR-32): a project's health reads what was opened, closed and
-- merged in a period.
CREATE INDEX issues_project_created_idx ON issues (project_id, created_at);
CREATE INDEX issues_project_closed_idx ON issues (project_id, closed_at) WHERE closed_at IS NOT NULL;
CREATE INDEX merge_requests_project_created_idx ON merge_requests (project_id, created_at);
CREATE INDEX merge_requests_project_merged_idx ON merge_requests (project_id, merged_at) WHERE state = 'merged';
