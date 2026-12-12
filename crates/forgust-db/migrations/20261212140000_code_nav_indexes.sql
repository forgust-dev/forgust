-- Code navigation from CI (FOR-37, step 2): what a SCIP index uploaded as a
-- job's `scip` report says. A commit has one per job that indexed it (a
-- pipeline may index each language in a job of its own; a job's newer index
-- replaces its older one). No row per occurrence: a file's occurrences are one
-- compressed value.

CREATE TABLE code_nav_indexes (
    id          bigserial PRIMARY KEY,
    project_id  bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    commit_sha  text   NOT NULL,
    build_id    bigint NOT NULL REFERENCES ci_builds (id) ON DELETE CASCADE,
    -- the report it was read from: expired or erased, the index goes with it
    artifact_id bigint NOT NULL REFERENCES ci_job_artifacts (id) ON DELETE CASCADE,
    -- the indexer that wrote it (`rust-analyzer 1.85.0`), as the index says
    tool        text   NOT NULL DEFAULT '',
    -- past a limit: what was read is kept
    partial     boolean NOT NULL DEFAULT false,
    -- why it could not be read; nothing else is kept then
    error       text,
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (build_id)
);
CREATE INDEX code_nav_indexes_project ON code_nav_indexes (project_id, created_at DESC);
CREATE INDEX code_nav_indexes_commit ON code_nav_indexes (project_id, commit_sha);
CREATE INDEX code_nav_indexes_artifact ON code_nav_indexes (artifact_id);

-- One file of an index: its occurrences, sorted by position (code_nav::scip).
CREATE TABLE code_nav_documents (
    index_id    bigint  NOT NULL REFERENCES code_nav_indexes (id) ON DELETE CASCADE,
    path        text    NOT NULL,
    -- how its columns count: 1 UTF-8 bytes, 2 UTF-16 units, 3 characters
    encoding    smallint NOT NULL,
    occurrences bytea   NOT NULL,
    PRIMARY KEY (index_id, path)
);

-- A symbol of the project an index defines or uses (not a file's locals).
CREATE TABLE code_nav_symbols (
    index_id      bigint  NOT NULL REFERENCES code_nav_indexes (id) ON DELETE CASCADE,
    id            integer NOT NULL,
    symbol        text    NOT NULL,
    -- SCIP's SymbolInformation.Kind; 0 when unknown
    kind          integer NOT NULL DEFAULT 0,
    signature     text    NOT NULL DEFAULT '',
    documentation text    NOT NULL DEFAULT '',
    -- where it is defined, in this index (none: outside the project)
    def_path      text,
    def_line      integer,
    -- the files that mention it, for its references
    files         text[]  NOT NULL DEFAULT '{}',
    PRIMARY KEY (index_id, id)
);
