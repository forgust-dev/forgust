-- When a personal access token was revoked: invalid tokens drop out of their
-- owner's list a while after revocation or expiry. Tokens revoked before this
-- count as revoked now.
ALTER TABLE personal_access_tokens ADD COLUMN revoked_at timestamptz;
UPDATE personal_access_tokens SET revoked_at = now() WHERE revoked;
