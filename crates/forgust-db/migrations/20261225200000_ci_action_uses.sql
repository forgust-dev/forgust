-- The actions and functions each project's pipelines use, for the admin area:
-- what a workflow's steps name (pinned with the pipeline) and what those call
-- (pinned as the job runs). One row per project, reference and kind, its latest pin;
-- one not used for 90 days goes (ci_actions::forget_unused). Starts empty: what
-- ran before is only in the jobs' definitions.
CREATE TABLE ci_action_uses (
    project_id    bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    -- as written in `uses:`
    reference     text   NOT NULL,
    -- `action` (a git repository's), `image` (`docker://` in a workflow),
    -- `action_image` (one an action runs) or `function`
    kind          text   NOT NULL CHECK (kind IN ('action', 'image', 'action_image', 'function')),
    -- an action's repository, where the reference pointed then
    url           text,
    -- the commit or the image's digest
    digest        text   NOT NULL,
    last_used_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, reference, kind)
);
CREATE INDEX ci_action_uses_last_used_idx ON ci_action_uses (last_used_at);
