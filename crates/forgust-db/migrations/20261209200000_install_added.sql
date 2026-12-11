-- Packages a Maintainer adds to a project's Install card by name: those its README does not
-- name. Each is shown only while its registry says the package is the project's, as a package
-- read from the default branch is.
CREATE TABLE install_added (
    project_id  bigint      NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    ecosystem   text        NOT NULL CHECK (ecosystem IN ('cargo', 'npm', 'pypi')),
    name        text        NOT NULL,
    usage       text        NOT NULL CHECK (usage IN ('command', 'library')),
    -- what it runs, written by the server from the three above
    command     text        NOT NULL,
    added_by    bigint      REFERENCES users (id) ON DELETE SET NULL,
    added_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, ecosystem, name, usage)
);

-- A command that is on the card only because a Maintainer added its package (none read from
-- the default branch says the same): replaced with the others at each read.
ALTER TABLE install_lines ADD COLUMN added boolean NOT NULL DEFAULT false;
