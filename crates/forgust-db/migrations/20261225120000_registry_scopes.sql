-- An access token's scopes open the registry apart from the code: read_registry, write_registry.
-- Until now its images came with the code. Each token keeps what it opened: api opens both, read_api
-- and mcp read both, and the others are given the scope of what they did.
UPDATE personal_access_tokens SET scopes = scopes || '{write_registry}'
 WHERE 'write_repository' = ANY (scopes) AND NOT scopes && '{api,write_registry}';
UPDATE personal_access_tokens SET scopes = scopes || '{read_registry}'
 WHERE 'read_repository' = ANY (scopes) AND NOT scopes && '{api,read_api,mcp,read_registry,write_registry}';
