-- AI commands: `/labels` (labels of the project's that fit a merge request,
-- put on by who applies them), and the commands a project has run by
-- themselves when a merge request is ready.

ALTER TABLE ai_review_runs DROP CONSTRAINT ai_review_runs_command_check;
ALTER TABLE ai_review_runs
    ADD CONSTRAINT ai_review_runs_command_check CHECK (command IN ('review', 'describe', 'ask', 'labels')),
    -- `/labels`' suggestion, by name
    ADD COLUMN suggested_labels text[],
    -- nobody asked: it says nothing when it has nothing to post
    ADD COLUMN automatic boolean NOT NULL DEFAULT false;

-- what the AI does by itself when a merge request is ready: suggest, or apply
-- what it suggests without a person
ALTER TABLE ai_review_settings
    ADD COLUMN auto_describe text NOT NULL DEFAULT 'off' CHECK (auto_describe IN ('off', 'suggest', 'apply')),
    ADD COLUMN auto_labels text NOT NULL DEFAULT 'off' CHECK (auto_labels IN ('off', 'suggest', 'apply')),
    ADD COLUMN auto_review boolean NOT NULL DEFAULT false;

-- what is to run by itself, one at a time per merge request and as many at
-- once as the instance allows
CREATE TABLE ai_review_queue (
    merge_request_id  bigint      NOT NULL REFERENCES merge_requests(id) ON DELETE CASCADE,
    command           text        NOT NULL CHECK (command IN ('describe', 'labels', 'review')),
    -- who opened the merge request, or made it ready: it runs in their name
    user_id           bigint      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at        timestamptz NOT NULL DEFAULT now(),
    -- one that could not start goes behind the others
    tried_at          timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (merge_request_id, command)
);
