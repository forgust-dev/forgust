-- The AI assistants connected over MCP, as their owner sees them in their settings:
-- which client each token is (what it said when it connected), and its last calls.

-- `clientInfo` of the last MCP `initialize`: "Claude Code 2.1.3"
ALTER TABLE personal_access_tokens ADD COLUMN mcp_client text;

-- How many calls the instance keeps per token (for 7 days), as administrators set it.
ALTER TABLE instance_settings ADD COLUMN mcp_calls_kept integer NOT NULL DEFAULT 1000
    CHECK (mcp_calls_kept BETWEEN 10 AND 100000);

-- The last calls of each token (see above): the tool, the project and a short
-- target ("!12", "src/main.rs"), never the arguments themselves.
CREATE TABLE mcp_calls (
    id         bigserial PRIMARY KEY,
    token_id   bigint  NOT NULL REFERENCES personal_access_tokens (id) ON DELETE CASCADE,
    tool       text    NOT NULL,
    project_id bigint  REFERENCES projects (id) ON DELETE SET NULL,
    target     text    NOT NULL DEFAULT '',
    write      boolean NOT NULL,
    ok         boolean NOT NULL,
    at         timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX mcp_calls_token_idx ON mcp_calls (token_id, id DESC);
