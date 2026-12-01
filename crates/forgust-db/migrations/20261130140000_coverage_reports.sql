-- Line coverage from `artifacts:reports:coverage_report` (Cobertura or JaCoCo):
-- one row per job that uploaded a report, and one per file of it, with the
-- report's paths resolved to the repository's at the pipeline's commit.
CREATE TABLE ci_build_coverage_reports (
    build_id    bigint PRIMARY KEY REFERENCES ci_builds (id) ON DELETE CASCADE,
    pipeline_id bigint NOT NULL REFERENCES ci_pipelines (id) ON DELETE CASCADE,
    files       int    NOT NULL DEFAULT 0,
    -- files of the report that match no file of the repository
    unresolved  int    NOT NULL DEFAULT 0,
    -- past a limit (the report's or the repository's size): the rest is left out
    truncated   boolean NOT NULL DEFAULT false,
    error       text,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ci_build_coverage_reports_pipeline ON ci_build_coverage_reports (pipeline_id);

CREATE TABLE ci_build_coverage_files (
    build_id    bigint NOT NULL REFERENCES ci_build_coverage_reports (build_id) ON DELETE CASCADE,
    pipeline_id bigint NOT NULL REFERENCES ci_pipelines (id) ON DELETE CASCADE,
    path        text   NOT NULL,
    -- line numbers, ascending, and the hits of each (0: not covered)
    lines       int[]  NOT NULL,
    hits        int[]  NOT NULL,
    PRIMARY KEY (build_id, path)
);
CREATE INDEX ci_build_coverage_files_pipeline ON ci_build_coverage_files (pipeline_id, path);
