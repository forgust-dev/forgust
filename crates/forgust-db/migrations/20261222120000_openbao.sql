-- OpenBao (ADR-0033): Forgust's data keys, wrapped by OpenBao's transit engine.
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

-- When the key stopped signing (OpenBao signs instead): its public half stays
-- published for as long as a token it signed can live.
ALTER TABLE instance_keys ADD COLUMN retired_at timestamptz;

-- 'openbao': the sealed value is a reference (`mount/path#field`), read when a job starts.
ALTER TABLE ci_variables ADD COLUMN source text NOT NULL DEFAULT 'value' CHECK (source IN ('value', 'openbao'));
