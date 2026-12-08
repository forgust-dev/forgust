-- Caches of `.forgust/workflows` jobs shared between runners, and the uploads
-- a Forgust runner has started (artifacts and caches go straight to the blob
-- store, then the runner says they're done).

-- One per project and key; the key already says whether the ref is protected.
CREATE TABLE ci_caches (
    id          bigserial PRIMARY KEY,
    project_id  bigint NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    key         text NOT NULL,
    blob_key    text NOT NULL,
    size        bigint NOT NULL,
    sha256      text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    used_at     timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, key)
);
CREATE INDEX ci_caches_used_idx ON ci_caches (project_id, used_at);
CREATE INDEX ci_caches_blob_key_idx ON ci_caches (blob_key);
CREATE TRIGGER ci_caches_blob AFTER DELETE ON ci_caches FOR EACH ROW EXECUTE FUNCTION queue_blob_deletion();

-- An upload until the runner says it's done; then its blob belongs to an
-- artifact or a cache, so deleting the row doesn't delete the blob (stale
-- ones are swept, blob included, by the server).
CREATE TABLE ci_runner_uploads (
    id          bigserial PRIMARY KEY,
    build_id    bigint NOT NULL REFERENCES ci_builds (id) ON DELETE CASCADE,
    kind        text NOT NULL CHECK (kind IN ('artifact', 'cache')),
    meta        jsonb NOT NULL,
    blob_key    text NOT NULL,
    size        bigint NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ci_runner_uploads_created_idx ON ci_runner_uploads (created_at);
CREATE INDEX ci_runner_uploads_blob_key_idx ON ci_runner_uploads (blob_key);

-- Shared caches count against the project's storage.
CREATE OR REPLACE FUNCTION project_storage_bytes(pid bigint) RETURNS bigint LANGUAGE sql STABLE AS $$
    SELECT (SELECT repository_bytes FROM projects WHERE id = pid)
         + coalesce((SELECT sum(o.size) FROM lfs_objects_projects l JOIN lfs_objects o ON o.oid = l.oid WHERE l.project_id = pid), 0)
         + coalesce((SELECT sum(size) FROM ci_job_artifacts WHERE project_id = pid), 0)
         + coalesce((SELECT sum(size) FROM ci_caches WHERE project_id = pid), 0)
         + coalesce((SELECT sum(b.size)
                       FROM (SELECT DISTINCT l.digest FROM registry_repository_blobs l
                               JOIN registry_repositories r ON r.id = l.repository_id WHERE r.project_id = pid) d
                       JOIN registry_blobs b ON b.digest = d.digest), 0)
         + coalesce((SELECT sum(size) FROM uploads WHERE project_id = pid), 0)
$$;
