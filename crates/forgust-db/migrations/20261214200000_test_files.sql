-- Each job's tests by the file they are written in (the Smart View's tests of a block), found
-- when its JUnit report is read from what the report writes: a file, or a Go package's or a
-- crate's folder (`.` for the root's). Reports read before have none.
CREATE TABLE ci_build_test_files (
    build_id    bigint NOT NULL REFERENCES ci_builds (id) ON DELETE CASCADE,
    pipeline_id bigint NOT NULL REFERENCES ci_pipelines (id) ON DELETE CASCADE,
    path        text   NOT NULL,
    total       int    NOT NULL,
    -- failed or errored
    failed      int    NOT NULL,
    skipped     int    NOT NULL,
    PRIMARY KEY (build_id, path)
);
CREATE INDEX ci_build_test_files_pipeline ON ci_build_test_files (pipeline_id, path);

-- The tests the report does not tell the file of; NULL for reports read before files were found.
ALTER TABLE ci_build_test_reports ADD COLUMN unplaced int;
