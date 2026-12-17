-- A sign-in started from the setup page, with the setup token: the callback
-- creates the first administrator, while that token is still the live one.
ALTER TABLE oidc_states ADD COLUMN setup_token_hash text;
