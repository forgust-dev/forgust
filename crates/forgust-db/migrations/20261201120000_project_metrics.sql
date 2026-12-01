-- A project's analytics in the instance's Prometheus metrics (`/metrics`),
-- when its Maintainers turn it on: off by default, as it tells about the
-- activity of private projects to whoever reads the metrics.
ALTER TABLE projects ADD COLUMN metrics_export boolean NOT NULL DEFAULT false;
CREATE INDEX projects_metrics_export_idx ON projects (id) WHERE metrics_export;

-- The numbers `/metrics` shows for such a project, worked out by a scheduled
-- job (not on each scrape): a list of {name, labels, value}.
CREATE TABLE project_metrics (
    project_id bigint PRIMARY KEY REFERENCES projects (id) ON DELETE CASCADE,
    samples    jsonb  NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
