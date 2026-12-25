-- What the container registry's pages say of a tag: what its image runs on, who pushed it and
-- from which job.

-- `linux/amd64`, `linux/arm64/v8`…; empty for what is no image (a chart, a signature), NULL while
-- it was not read (images pushed before this: read when their tags are first listed)
ALTER TABLE registry_manifests
    ADD COLUMN platforms text[];

-- the last push of the tag; unknown for older ones
ALTER TABLE registry_tags
    ADD COLUMN pushed_by bigint REFERENCES users (id) ON DELETE SET NULL,
    ADD COLUMN build_id bigint REFERENCES ci_builds (id) ON DELETE SET NULL;
CREATE INDEX registry_tags_pushed_by_idx ON registry_tags (pushed_by) WHERE pushed_by IS NOT NULL;
CREATE INDEX registry_tags_build_idx ON registry_tags (build_id) WHERE build_id IS NOT NULL;

-- an image's tags are read the last pushed first
CREATE INDEX registry_tags_newest_idx ON registry_tags (repository_id, updated_at DESC, name);
