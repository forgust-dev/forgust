-- A restore's fallback keys find the newest cache of a project whose key
-- starts with a prefix: a byte-wise range over the keys.
CREATE INDEX ci_caches_key_prefix_idx ON ci_caches (project_id, (key COLLATE "C"));
