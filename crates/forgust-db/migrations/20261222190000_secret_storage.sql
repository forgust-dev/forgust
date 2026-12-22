-- The secret storage, OpenBao or HashiCorp Vault (ADR-0033): Forgust's data keys, wrapped
-- by its transit engine.
-- Empty without it: the key is then security.secret_key or <data_dir>/secret.key.
CREATE TABLE data_keys (
    -- the prefix of the values it sealed (`v2:…`); no prefix: version 1
    version          integer PRIMARY KEY CHECK (version > 0),
    -- transit's ciphertext of the 32 bytes
    wrapped          text        NOT NULL,
    created_at       timestamptz NOT NULL DEFAULT now(),
    -- when every server process had loaded it: new values are sealed with it since
    activated_at     timestamptz,
    -- when re-encrypting the older values was queued (or last at work), and when it ended
    reseal_queued_at timestamptz,
    resealed_at      timestamptz
);

-- What each running server process knows of the keys: a new one is used only
-- once all of them have it.
CREATE TABLE data_key_readers (
    process text        PRIMARY KEY,
    -- the newest key it can open values with, and the one it seals with
    loaded  integer     NOT NULL,
    sealing integer     NOT NULL,
    seen_at timestamptz NOT NULL DEFAULT now()
);

-- When the key stopped signing (the secret storage signs instead): its public half stays
-- published for as long as a token it signed can live.
ALTER TABLE instance_keys ADD COLUMN retired_at timestamptz;

-- The keys (SHA256:… of an SSH key) Forgust signed commits with: what they
-- signed stays verified after the key changed.
CREATE TABLE commit_signing_keys (
    fingerprint text        PRIMARY KEY,
    created_at  timestamptz NOT NULL DEFAULT now()
);

-- Sessions at the secret storage of running jobs that were lent temporary credentials:
-- renewed while the job runs, revoked once it ended.
CREATE TABLE ci_job_leases (
    id         bigserial   PRIMARY KEY,
    -- no reference: the job can be deleted before its session is revoked
    build_id   bigint      NOT NULL,
    token_enc  text        NOT NULL,
    -- the leases that can be renewed; revoking the token ends all of them
    leases     text[]      NOT NULL,
    renew_at   timestamptz NOT NULL,
    -- when the session ends by itself unless renewed
    ends_at    timestamptz NOT NULL
);
CREATE INDEX ci_job_leases_build_idx ON ci_job_leases (build_id);

-- 'reference': the sealed value is a reference (`mount/path#field`), read when a job starts.
ALTER TABLE ci_variables ADD COLUMN source text NOT NULL DEFAULT 'value' CHECK (source IN ('value', 'reference'));
