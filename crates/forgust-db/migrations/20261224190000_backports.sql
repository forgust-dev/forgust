-- Backports the Forgust bot was asked for (`/backport release/1.2`, or the label
-- `backport/release/1.2`), one per merge request and branch. A waiting one is
-- done once the merge request is merged.
CREATE TABLE merge_request_backports (
    id                bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    merge_request_id  bigint  NOT NULL REFERENCES merge_requests (id) ON DELETE CASCADE,
    branch            text    NOT NULL,
    -- who asked: it is done in their name, with the rights they have then
    user_id           bigint  REFERENCES users (id) ON DELETE SET NULL,
    -- they asked with an administrator's powers (not with a token that lacks them)
    as_admin          boolean NOT NULL DEFAULT false,
    -- asked by the label alone: taking the label off cancels it
    by_label          boolean NOT NULL,
    state             text    NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'opened', 'failed')),
    -- what its branch was made at, written just before the branch: a run cut
    -- short goes on from there
    head_sha          text,
    -- and whether what follows a push was queued for it
    pushed            boolean NOT NULL DEFAULT false,
    -- the merge request it opened
    opened_id         bigint  REFERENCES merge_requests (id) ON DELETE SET NULL,
    created_at        timestamptz NOT NULL DEFAULT now(),
    UNIQUE (merge_request_id, branch)
);
CREATE INDEX merge_request_backports_user_idx ON merge_request_backports (user_id);
CREATE INDEX merge_request_backports_opened_idx ON merge_request_backports (opened_id);

-- Where the target branch was when it was merged: what it brought is
-- `merged_onto..merge_commit_sha`, however it was merged. None for those merged
-- before, or imported.
ALTER TABLE merge_requests ADD COLUMN merged_onto text;
