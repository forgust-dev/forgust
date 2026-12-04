-- The hash a project's repository names its objects with, set at creation
-- (`git init --object-format`) and never changed.
ALTER TABLE projects
    ADD COLUMN object_format text NOT NULL DEFAULT 'sha1' CHECK (object_format IN ('sha1', 'sha256'));
