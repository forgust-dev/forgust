-- Packages of a project (ADR-0034): Python's first; other formats take the same tables.

CREATE TABLE packages (
    id            bigserial PRIMARY KEY,
    project_id    bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    format        text NOT NULL CHECK (format IN ('pypi')),
    -- as the format compares names (Python: lower case, each run of - _ . one -)
    name          text NOT NULL,
    -- as its last upload writes it
    display_name  text NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, format, name)
);

CREATE TABLE package_versions (
    id             bigserial PRIMARY KEY,
    package_id     bigint NOT NULL REFERENCES packages (id) ON DELETE CASCADE,
    version        text NOT NULL,
    -- as the format compares versions (Python: 1.0 and 1.0.0 are one)
    version_key    text NOT NULL,
    -- what the package says of itself, by its format
    metadata       jsonb NOT NULL,
    readme         text,
    readme_type    text,
    yanked_at      timestamptz,
    yanked_reason  text,
    published_by   bigint REFERENCES users (id) ON DELETE SET NULL,
    build_id       bigint REFERENCES ci_builds (id) ON DELETE SET NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    UNIQUE (package_id, version_key)
);
CREATE INDEX package_versions_published_by_idx ON package_versions (published_by);
CREATE INDEX package_versions_build_idx ON package_versions (build_id) WHERE build_id IS NOT NULL;

CREATE TABLE package_files (
    id               bigserial PRIMARY KEY,
    version_id       bigint NOT NULL REFERENCES package_versions (id) ON DELETE CASCADE,
    project_id       bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name             text NOT NULL,
    size             bigint NOT NULL,
    sha256           text NOT NULL,
    blob_key         text NOT NULL UNIQUE,
    requires_python  text,
    -- a wheel's METADATA, byte for byte, served apart from it, and its sha256
    metadata         bytea,
    metadata_sha256  text,
    created_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX package_files_version_idx ON package_files (version_id);
-- a download asks by name; a project's storage by its project alone
CREATE INDEX package_files_name_idx ON package_files (project_id, name);
CREATE TRIGGER package_files_blob AFTER DELETE ON package_files FOR EACH ROW EXECUTE FUNCTION queue_blob_deletion();

-- A file name is used once in a project, even after its file is deleted: what someone installed
-- by it is never replaced by something else.
CREATE TABLE package_file_names (
    project_id  bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    format      text NOT NULL,
    name        text NOT NULL,
    PRIMARY KEY (project_id, format, name)
);

-- Packages count against the project's storage.
CREATE OR REPLACE FUNCTION project_storage_bytes(pid bigint) RETURNS bigint LANGUAGE sql STABLE AS $$
    SELECT (SELECT repository_bytes FROM projects WHERE id = pid)
         + coalesce((SELECT sum(o.size) FROM lfs_objects_projects l JOIN lfs_objects o ON o.oid = l.oid WHERE l.project_id = pid), 0)
         + coalesce((SELECT sum(size) FROM ci_job_artifacts WHERE project_id = pid), 0)
         + coalesce((SELECT sum(size) FROM ci_caches WHERE project_id = pid), 0)
         + coalesce((SELECT sum(b.size)
                       FROM (SELECT DISTINCT l.digest FROM registry_repository_blobs l
                               JOIN registry_repositories r ON r.id = l.repository_id WHERE r.project_id = pid) d
                       JOIN registry_blobs b ON b.digest = d.digest), 0)
         + coalesce((SELECT sum(size) FROM package_files WHERE project_id = pid), 0)
         + coalesce((SELECT sum(size) FROM uploads WHERE project_id = pid), 0)
$$;
