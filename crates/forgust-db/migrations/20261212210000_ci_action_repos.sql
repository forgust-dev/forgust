-- The repositories of GitHub-style actions pipelines pinned, at a commit:
-- where each comes from, and whether the server keeps a copy runners download
-- (fetched on first use, dropped least recently used first past
-- `ci.actions_store_max_mb`). The copy's blob key is made from the url and sha.
CREATE TABLE ci_action_repos (
    url           text NOT NULL,
    sha           text NOT NULL,
    -- the copy's size in the blob store; NULL: not fetched (or dropped)
    bytes         bigint,
    last_used_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (url, sha)
);
CREATE INDEX ci_action_repos_used ON ci_action_repos (last_used_at) WHERE bytes IS NOT NULL;

-- The repository a git action the runner asked for was pinned in: a job is
-- served the copy of that repository only (NULL for functions).
ALTER TABLE ci_build_actions ADD COLUMN url text;
