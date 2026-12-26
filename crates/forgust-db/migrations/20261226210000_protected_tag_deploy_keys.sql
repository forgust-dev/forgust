-- As a protected branch's: whether deploy keys that may push create the tags a rule matches.
ALTER TABLE protected_tags ADD COLUMN allow_deploy_keys boolean NOT NULL DEFAULT false;
