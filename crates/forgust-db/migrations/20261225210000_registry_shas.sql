-- An image pushed at each commit is tagged with its sha: those tags are listed apart from the names
-- (`1.3.0`, `latest`), which they would bury.

-- The commit's sha a tag says (`e37a083f`, `sha-e37a083`, `main-e37a083f`, `1.4.2-3-ge37a083f` as git
-- describes it), NULL for a name: a part of it of 7 characters at least, 0-9 and a-f, which begins the commit
-- given, or is said to be one (`sha-4821390`), or holds a digit and a letter both (`4821390` is a number,
-- `defaced` a word) and no date (`20261225b`; a whole sha may hold one by chance).
CREATE FUNCTION registry_tag_sha(tag text, commit_sha text) RETURNS text LANGUAGE sql IMMUTABLE AS $$
    SELECT part FROM regexp_split_to_table(tag, '[-_.]g?') part
     WHERE part ~ '^[0-9a-f]{7,64}$'
       AND (starts_with(commit_sha, part)
            OR tag ~ ('(^|[-_.])(sha[-_]|g)' || part || '([-_.]|$)')
            OR (part ~ '[0-9]' AND part ~ '[a-f]'
                AND (length(part) >= 40 OR part !~ '20[0-9]{2}(0[1-9]|1[0-2])(0[1-9]|[12][0-9]|3[01])')))
     ORDER BY starts_with(commit_sha, part) DESC NULLS LAST, length(part) DESC LIMIT 1
$$;

-- worked out as the tag is pushed, by the commit its job ran on, or one of the project's; here by those its
-- pipelines ran on. A Helm chart's versions are all names (what they hold was not looked at yet: their
-- manifests tell them)
ALTER TABLE registry_tags
    ADD COLUMN sha text;
UPDATE registry_tags t
   SET sha = registry_tag_sha(t.name, (
           SELECT p.sha FROM regexp_split_to_table(t.name, '[-_.]g?') part
            -- the first at or after it, one step of the index: it begins with it, or none does
            CROSS JOIN LATERAL (SELECT p.sha FROM ci_pipelines p WHERE p.project_id = r.project_id AND p.sha >= part ORDER BY p.sha LIMIT 1) p
            WHERE part ~ '^[0-9a-f]{7,64}$' AND starts_with(p.sha, part) LIMIT 1))
  FROM registry_manifests m JOIN registry_repositories r ON r.id = m.repository_id
 WHERE m.id = t.manifest_id AND position('application/vnd.cncf.helm.config.v1+json'::bytea IN m.payload) = 0;

-- the newest name of an image is asked with its pages, however many commits were pushed since
CREATE INDEX registry_tags_named_idx ON registry_tags (repository_id, updated_at DESC, name) WHERE sha IS NULL;
