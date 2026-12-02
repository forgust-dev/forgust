-- Stars: a person marks a project to find it first (the switcher, the Projects page);
-- the count on the project says how many did.
CREATE TABLE project_stars (
    user_id    bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    project_id bigint      NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, project_id)
);
-- a project's count
CREATE INDEX project_stars_project_idx ON project_stars (project_id);
-- a person's stars, the latest first (`projects::starred_by`)
CREATE INDEX project_stars_user_idx ON project_stars (user_id, created_at DESC, project_id DESC);

-- a project's active schedules (what needs attention in it, `ci::failed_schedules`)
CREATE INDEX ci_pipeline_schedules_project_idx ON ci_pipeline_schedules (project_id) WHERE active;
