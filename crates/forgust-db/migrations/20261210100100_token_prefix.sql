-- The first characters of a personal access token's secret (`fgpat-` and 8
-- more), shown in its list and audit events so an old token can be told
-- apart and found by what a script or a log still holds. Unknown for older tokens.
ALTER TABLE personal_access_tokens ADD COLUMN token_prefix text;
