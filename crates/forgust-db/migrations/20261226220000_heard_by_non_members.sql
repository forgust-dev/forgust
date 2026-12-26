-- What a person's inbox and to-dos may show of a project: anyone's when it is public, a signed-in
-- person's when it is internal (not an external user's), else a member's (merge requests and
-- pipelines are code: Reporters and up).
CREATE FUNCTION project_heard(visibility smallint, external boolean, admin boolean, level smallint, target text) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT visibility = 20
        OR admin
        OR (visibility = 10 AND NOT external)
        OR coalesce(level >= 20 OR target = 'issue' AND level IS NOT NULL, false)
$$;

CREATE OR REPLACE VIEW listed_notifications AS
SELECT n.*
FROM notifications n
JOIN projects p ON p.id = n.project_id
JOIN users me ON me.id = n.user_id
LEFT JOIN listed_project_authorizations a ON a.project_id = n.project_id AND a.user_id = n.user_id
LEFT JOIN issues i ON n.target_type = 'issue' AND i.project_id = n.project_id AND i.iid = n.target_iid
WHERE project_heard(p.visibility, me.is_external, me.is_admin, a.access_level, n.target_type)
  AND (i.id IS NULL OR issue_visible(i, me.id, me.is_admin))
  AND (NOT n.internal OR sees_internal(n.project_id, me.id, me.is_admin));

-- An email's "stop emails" link stops a project's emails and leaves the bell. No level: the
-- person's default.
ALTER TABLE notification_settings
    ALTER COLUMN level DROP NOT NULL,
    ADD COLUMN emails boolean NOT NULL DEFAULT true;
