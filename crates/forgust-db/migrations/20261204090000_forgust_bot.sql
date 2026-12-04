-- The Forgust bot (ADR-0026): one account of the instance, `forgust-bot`, that
-- carries out the commands people write in comments (`/label ~bug`), labels
-- merge requests and asks for their review, in the projects that turned it
-- on, by the rules of `.forgust/bot.toml`.

ALTER TABLE users DROP CONSTRAINT users_user_type_check;
ALTER TABLE users ADD CONSTRAINT users_user_type_check
    CHECK (user_type IN ('human', 'project_bot', 'group_bot', 'renovate_bot', 'security_bot', 'ai_review_bot', 'smart_view_bot', 'forgust_bot'));

-- a project with no row never chose (a group above may choose for it)
CREATE TABLE bot_settings (
    project_id  bigint  PRIMARY KEY REFERENCES projects (id) ON DELETE CASCADE,
    enabled     boolean NOT NULL DEFAULT false,
    -- who turned it on or off
    user_id     bigint  REFERENCES users (id) ON DELETE SET NULL,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

-- a group turns the bot on for its projects (those that never chose, and new
-- ones)
CREATE TABLE bot_group_defaults (
    namespace_id  bigint PRIMARY KEY REFERENCES namespaces (id) ON DELETE CASCADE,
    enabled       boolean NOT NULL DEFAULT false,
    updated_at    timestamptz NOT NULL DEFAULT now()
);

-- `/hold`: a merge request that must not merge until `/unhold`
CREATE TABLE merge_request_holds (
    merge_request_id  bigint PRIMARY KEY REFERENCES merge_requests (id) ON DELETE CASCADE,
    -- who asked for it
    user_id           bigint REFERENCES users (id) ON DELETE SET NULL,
    created_at        timestamptz NOT NULL DEFAULT now()
);

-- the labels its rules (`[labels]`) asked for last time. A label is put on
-- when a rule starts to ask for it and taken off when none does any more, so
-- one that a person removed meanwhile is not put back at the next push.
CREATE TABLE merge_request_auto_labels (
    merge_request_id  bigint  NOT NULL REFERENCES merge_requests (id) ON DELETE CASCADE,
    name              text    NOT NULL,
    -- the bot put it on; false: it was on already (a person's), and the bot
    -- never takes it off
    added             boolean NOT NULL,
    PRIMARY KEY (merge_request_id, name)
);

-- reviews it asked for (`[reviewers]`), once per merge request: reviewers
-- taken off afterwards are not replaced
CREATE TABLE merge_request_bot_reviews (
    merge_request_id  bigint PRIMARY KEY REFERENCES merge_requests (id) ON DELETE CASCADE,
    created_at        timestamptz NOT NULL DEFAULT now()
);

-- when the bot last chose each person in a project: the next turn goes to
-- whoever was asked longest ago
CREATE TABLE bot_review_turns (
    project_id  bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    user_id     bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    picked_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, user_id)
);
