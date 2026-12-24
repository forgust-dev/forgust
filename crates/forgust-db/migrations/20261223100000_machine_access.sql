-- What machines reach projects with (deploy tokens and keys, access tokens):
-- when each was last used, who answers for it, and a secret replaced without
-- cutting off the machine that still holds the one before.

ALTER TABLE deploy_tokens
    ADD COLUMN last_used_at timestamptz,
    -- as personal_access_tokens.token_prefix; unknown for older tokens
    ADD COLUMN token_prefix text,
    -- told before it expires; unknown for older tokens
    ADD COLUMN created_by bigint REFERENCES users (id) ON DELETE SET NULL,
    -- the secret before the last rotation, accepted until previous_expires_at
    ADD COLUMN previous_token_hash bytea,
    ADD COLUMN previous_expires_at timestamptz,
    -- the email about its coming expiry was sent; a rotation starts over
    ADD COLUMN expiry_warned_at timestamptz;
CREATE UNIQUE INDEX deploy_tokens_previous_idx ON deploy_tokens (previous_token_hash) WHERE previous_token_hash IS NOT NULL;
CREATE INDEX deploy_tokens_expiry_idx ON deploy_tokens (expires_at) WHERE NOT revoked AND expiry_warned_at IS NULL;

-- only project and group access tokens rotate: an OAuth refresh replaces its secret at once
ALTER TABLE personal_access_tokens
    ADD COLUMN previous_token_hash bytea,
    ADD COLUMN previous_expires_at timestamptz,
    ADD COLUMN expiry_warned_at timestamptz;
CREATE UNIQUE INDEX personal_access_tokens_previous_idx ON personal_access_tokens (previous_token_hash) WHERE previous_token_hash IS NOT NULL;
CREATE INDEX personal_access_tokens_expiry_idx ON personal_access_tokens (expires_at) WHERE NOT revoked AND expiry_warned_at IS NULL;

-- A deploy key may serve several projects: each decides until when, and sees
-- only its own use of it.
ALTER TABLE deploy_keys_projects
    ADD COLUMN created_at timestamptz,
    ADD COLUMN created_by bigint REFERENCES users (id) ON DELETE SET NULL,
    ADD COLUMN expires_at timestamptz,
    ADD COLUMN last_used_at timestamptz,
    ADD COLUMN expiry_warned_at timestamptz;
UPDATE deploy_keys_projects l SET created_at = k.created_at FROM ssh_keys k WHERE k.id = l.deploy_key_id;
-- a key of one project was last used there; for a shared one, where is unknown
UPDATE deploy_keys_projects l SET last_used_at = k.last_used_at FROM ssh_keys k
 WHERE k.id = l.deploy_key_id AND NOT EXISTS (
    SELECT 1 FROM deploy_keys_projects o WHERE o.deploy_key_id = l.deploy_key_id AND o.project_id <> l.project_id);
ALTER TABLE deploy_keys_projects ALTER COLUMN created_at SET NOT NULL, ALTER COLUMN created_at SET DEFAULT now();

-- the page listing them reads all three by project or group
CREATE INDEX deploy_keys_projects_project_idx ON deploy_keys_projects (project_id);
CREATE INDEX users_bot_source_idx ON users (bot_source_type, bot_source_id) WHERE bot_source_id IS NOT NULL;
