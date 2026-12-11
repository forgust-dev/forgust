-- The Install card (the Overview): the commands that install a public project's own packages
-- from their registry (crates.io, npm, PyPI), read from its default branch's manifests and root
-- README (forgust-assay's `install`), each shown while its registry confirms it.

-- The default branch's commit the commands were read from: read again when it moves.
CREATE TABLE install_reads (
    project_id  bigint      PRIMARY KEY REFERENCES projects (id) ON DELETE CASCADE,
    -- empty: no commit to read (an empty repository)
    commit_sha  text        NOT NULL,
    -- why nothing was read though there may be commands: files too many or too large, a map
    -- that could not be made; NULL when everything was read
    incomplete  text,
    read_at     timestamptz NOT NULL DEFAULT now()
);

-- The commands read, in the order of the manifests.
CREATE TABLE install_lines (
    project_id  bigint  NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    position    integer NOT NULL,
    ecosystem   text    NOT NULL CHECK (ecosystem IN ('cargo', 'npm', 'pypi')),
    name        text    NOT NULL,
    usage       text    NOT NULL CHECK (usage IN ('command', 'library')),
    command     text    NOT NULL,
    PRIMARY KEY (project_id, position)
);
-- answers no command needs any more are forgotten
CREATE INDEX install_lines_name_idx ON install_lines (ecosystem, name);

-- What a registry last answered about a name, shared by every project that declares it. A
-- request that fails keeps that answer, and the first failure since is kept too: a line shows
-- for 7 days of failures at most.
CREATE TABLE registry_answers (
    ecosystem     text        NOT NULL CHECK (ecosystem IN ('cargo', 'npm', 'pypi')),
    name          text        NOT NULL,
    -- false: the registry has no such name; NULL: it never answered
    found         boolean,
    version       text,
    -- the addresses the package declares (its repository, homepage, documentation…)
    urls          text[]      NOT NULL DEFAULT '{}',
    -- why it cannot be installed as is (yanked, deprecated…); NULL when it can
    unusable      jsonb,
    -- the answer's ETag, sent back so an unchanged one costs the registry nothing
    etag          text,
    answered_at   timestamptz,
    tried_at      timestamptz NOT NULL DEFAULT now(),
    failing_since timestamptz,
    PRIMARY KEY (ecosystem, name)
);
-- a registry is asked one request at a time: when it last was
CREATE INDEX registry_answers_tried_idx ON registry_answers (ecosystem, tried_at);

-- The commands a Maintainer hid, by package: hidden again if the package leaves the card and
-- comes back.
CREATE TABLE install_hidden (
    project_id  bigint      NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    ecosystem   text        NOT NULL CHECK (ecosystem IN ('cargo', 'npm', 'pypi')),
    name        text        NOT NULL,
    hidden_by   bigint      REFERENCES users (id) ON DELETE SET NULL,
    hidden_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, ecosystem, name)
);

-- A command is confirmed for an imported project by the address it was imported from too.
-- and by the addresses it had before a rename (the card looks them up on each view)
CREATE INDEX redirect_routes_source_idx ON redirect_routes (source_type, source_id);
CREATE INDEX import_projects_project_idx ON import_projects (project_id) WHERE project_id IS NOT NULL;

-- Asking the registries at all: Admin > Settings turns it off.
ALTER TABLE instance_settings ADD COLUMN install_card_enabled boolean NOT NULL DEFAULT true;
