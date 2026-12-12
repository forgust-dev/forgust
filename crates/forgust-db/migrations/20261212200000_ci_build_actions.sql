-- The functions a job's functions called by tag, as the runner that ran it
-- pinned them (those its steps name are pinned in its spec when the pipeline
-- is created).
CREATE TABLE ci_build_actions (
    build_id    bigint NOT NULL REFERENCES ci_builds (id) ON DELETE CASCADE,
    reference   text NOT NULL,
    digest      text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (build_id, reference)
);
