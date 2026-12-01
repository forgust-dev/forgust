-- Contributors (FOR-32): commits per author per day on a project's default
-- branch, counted by a background job after pushes, so analytics need no
-- walk of the history. Merge commits are left out.
CREATE TABLE commit_activity (
    project_id   bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    -- the author date's day, in UTC
    day          date   NOT NULL,
    -- the author's email, in lower case: one person across names
    author_email text   NOT NULL,
    -- the latest name seen with that email
    author_name  text   NOT NULL,
    commits      int    NOT NULL,
    PRIMARY KEY (project_id, day, author_email)
);
CREATE INDEX commit_activity_author_idx ON commit_activity (project_id, author_email, day);

-- How far the job counted: the default branch and its commit at the time.
-- A history that is no longer behind that commit (a force push, another
-- default branch) is counted again from scratch.
CREATE TABLE commit_activity_state (
    project_id  bigint  PRIMARY KEY REFERENCES projects (id) ON DELETE CASCADE,
    branch      text    NOT NULL,
    head_sha    text    NOT NULL,
    -- the history is longer than the job reads: only its newest commits count
    truncated   boolean NOT NULL DEFAULT false,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

-- The release a merged merge request first shipped in: its merge commit is
-- in the release's tag and not in the previous release's.
CREATE TABLE merge_request_releases (
    merge_request_id bigint PRIMARY KEY REFERENCES merge_requests (id) ON DELETE CASCADE,
    release_id       bigint NOT NULL REFERENCES releases (id) ON DELETE CASCADE
);
CREATE INDEX merge_request_releases_release_idx ON merge_request_releases (release_id);

-- Releases whose merge requests were looked for (a tag not pushed yet is
-- looked for again later).
CREATE TABLE release_scans (
    release_id bigint PRIMARY KEY REFERENCES releases (id) ON DELETE CASCADE,
    scanned_at timestamptz NOT NULL DEFAULT now()
);
