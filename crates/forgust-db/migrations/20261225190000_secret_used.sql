-- When the secret a machine's access has now was last used: a rotation starts it over, while last_used_at
-- counts the secret before too, which goes on working for a time. Unknown until the next use of each.
ALTER TABLE deploy_tokens ADD COLUMN secret_used_at timestamptz;
ALTER TABLE personal_access_tokens ADD COLUMN secret_used_at timestamptz;
