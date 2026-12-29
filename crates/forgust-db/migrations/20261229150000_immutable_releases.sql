-- Releases that can't change once made: their tag stays where it is and their links as they are.
ALTER TABLE projects ADD COLUMN immutable_releases boolean NOT NULL DEFAULT false;

-- The tags of releases made while it was on. A name stays once its release is deleted: it never
-- names anything else in this project.
CREATE TABLE immutable_release_tags (
    project_id bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    tag_name   text   NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, tag_name)
);
