-- Forgust's own runner (ADR-0027, ADR-0028 amendment 1). A runner is either a
-- gitlab-runner (glrt- token on /api/v4) or a Forgust runner (an Ed25519 key,
-- proved on every connection to /api/runner/v1/connect). Registering a Forgust
-- runner spends its glrt- token: the hash is replaced by one of a random token.
ALTER TABLE ci_runners
    ADD COLUMN runner_type text NOT NULL DEFAULT 'gitlab' CHECK (runner_type IN ('gitlab', 'forgust')),
    ADD COLUMN public_key bytea UNIQUE,
    ADD COLUMN key_registered_at timestamptz,
    ADD CONSTRAINT ci_runners_forgust_key CHECK (
        (runner_type = 'gitlab' AND public_key IS NULL)
        OR (runner_type = 'forgust' AND public_key IS NOT NULL AND key_registered_at IS NOT NULL)
    );
