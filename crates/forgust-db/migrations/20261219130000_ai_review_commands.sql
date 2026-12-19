-- AI commands (ADR-0032): `/review`, `/describe` and `/ask` in a merge
-- request's comments run the AI review job, each its own command. A run
-- says which, what it was asked, and what `/describe` suggested until
-- someone applies it.

ALTER TABLE ai_review_runs
    ADD COLUMN command text NOT NULL DEFAULT 'review' CHECK (command IN ('review', 'describe', 'ask')),
    -- `/ask`'s question
    ADD COLUMN question text,
    -- the comment that asked: the AI marks it 👀 while at work, and answers,
    -- or says why it could not, in its thread
    ADD COLUMN note_id bigint REFERENCES notes(id) ON DELETE SET NULL,
    -- the comment was internal: so is the reply, even once the comment is gone
    ADD COLUMN internal boolean NOT NULL DEFAULT false,
    -- `/describe`'s suggestion, and the comment it is posted in (applied from there)
    ADD COLUMN suggested_title text,
    ADD COLUMN suggested_description text,
    ADD COLUMN suggestion_note_id bigint REFERENCES notes(id) ON DELETE SET NULL,
    ADD COLUMN applied_by bigint REFERENCES users(id) ON DELETE SET NULL,
    ADD COLUMN applied_at timestamptz,
    ADD CONSTRAINT ai_review_runs_question CHECK ((command = 'ask') = (question IS NOT NULL));

CREATE INDEX ai_review_runs_mr_command_idx ON ai_review_runs (merge_request_id, command, created_at DESC);
