-- What is pushed to the registry is told apart: a cleanup counts images, charts and build caches
-- each on their own, and charts have a list of their own.

-- `image`, `chart` (Helm's), `cache` (BuildKit's) or `other` (a signature, an SBOM…); NULL while it
-- was not looked at (pushed before this: the registry's sweep looks at those)
ALTER TABLE registry_manifests
    ADD COLUMN kind text CHECK (kind IN ('image', 'chart', 'cache', 'other'));

-- what is left to look at: nothing, soon after the upgrade
CREATE INDEX registry_manifests_unlooked_idx ON registry_manifests (repository_id) WHERE kind IS NULL;
-- whether a project holds charts is asked with each of its pages
CREATE INDEX registry_manifests_chart_idx ON registry_manifests (repository_id) WHERE kind = 'chart';
