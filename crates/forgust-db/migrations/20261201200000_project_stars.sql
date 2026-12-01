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
