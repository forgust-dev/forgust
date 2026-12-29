-- The reminder of what a project has not released yet, put away by one of those who release there:
-- until its next release, or for good.
CREATE TABLE release_reminders_hidden (
    user_id    bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    project_id bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    for_good   boolean NOT NULL,
    hidden_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, project_id)
);
-- a project's, when it is deleted
CREATE INDEX release_reminders_hidden_project_idx ON release_reminders_hidden (project_id);
