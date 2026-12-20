//! The AI assistants connected over MCP: which client each token is, and its
//! last calls (the tool, the project, a short target; never the arguments).

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgExecutor;

use crate::Result;

/// How long calls are kept (how many: the instance's `mcp_calls_kept`).
pub const CALLS_DAYS: i32 = 7;

/// A live token of the user an MCP client has used.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct McpAgent {
    /// The access token's id (revoking it disconnects the assistant).
    pub id: i64,
    /// The token's name: an OAuth client's own, or the one its owner gave it.
    pub name: String,
    pub token_prefix: Option<String>,
    pub scopes: Vec<String>,
    /// What the client said it is when it connected ("Claude Code 2.1.3").
    pub client: Option<String>,
    /// Signed in through the browser (OAuth), rather than a token pasted in.
    pub oauth: bool,
    /// Its last MCP call.
    pub last_used_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

/// One MCP call, as the list of an assistant shows it.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct McpCall {
    /// Its order: a page of calls goes on from before the last one shown.
    pub id: i64,
    /// Whose call: the list groups them by assistant.
    #[serde(skip)]
    #[schema(ignore)]
    pub token_id: i64,
    pub tool: String,
    /// The project's path, while it exists and the owner may still see it.
    pub project: Option<String>,
    /// Its id, to check that.
    #[serde(skip)]
    #[schema(ignore)]
    pub project_id: Option<i64>,
    /// What it was about: "!12", "#3", "src/main.rs", "pipeline 45".
    pub target: String,
    /// The tool changes things.
    pub write: bool,
    /// It answered without an error.
    pub ok: bool,
    pub at: DateTime<Utc>,
}

/// The client a token's MCP session said it is (at `initialize`).
pub async fn set_client(e: impl PgExecutor<'_>, token_id: i64, client: &str) -> Result<()> {
    sqlx::query!("UPDATE personal_access_tokens SET mcp_client = $2 WHERE id = $1 AND mcp_client IS DISTINCT FROM $2", token_id, client)
        .execute(e)
        .await?;
    Ok(())
}

/// A call to keep: the token, the tool, the project and target, whether it changes
/// things and whether it went through.
pub struct NewCall<'a> {
    pub token_id: i64,
    pub tool: &'a str,
    pub project_id: Option<i64>,
    pub target: &'a str,
    pub write: bool,
    pub ok: bool,
}

/// Keep a call; every tenth call of the table, drop the token's beyond the last
/// `kept` (a few more may wait for the next; [`prune_calls`] drops the old).
pub async fn record_call(e: impl PgExecutor<'_>, call: NewCall<'_>, kept: i64) -> Result<()> {
    sqlx::query!(
        r#"WITH new AS (
               INSERT INTO mcp_calls (token_id, tool, project_id, target, write, ok) VALUES ($1, $2, $3, $4, $5, $6) RETURNING id
           )
           DELETE FROM mcp_calls c
            WHERE c.token_id = $1 AND (SELECT id FROM new) % 10 = 0
              AND c.id <= (SELECT id FROM mcp_calls WHERE token_id = $1 ORDER BY id DESC OFFSET $7::bigint - 1 LIMIT 1)"#,
        call.token_id,
        call.tool,
        call.project_id,
        call.target,
        call.write,
        call.ok,
        kept,
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Calls older than [`CALLS_DAYS`] (the daily cleanup).
pub async fn prune_calls(e: impl PgExecutor<'_>) -> Result<u64> {
    Ok(sqlx::query!("DELETE FROM mcp_calls WHERE at < now() - make_interval(days => $1)", CALLS_DAYS).execute(e).await?.rows_affected())
}

/// The user's live tokens an MCP client has used, the most recent first.
pub async fn agents(e: impl PgExecutor<'_>, user_id: i64) -> Result<Vec<McpAgent>> {
    sqlx::query_as!(
        McpAgent,
        r#"SELECT t.id, t.name, t.token_prefix, t.scopes, t.mcp_client AS client, t.created_at,
                  t.mcp_used_at AS "last_used_at!",
                  EXISTS (SELECT 1 FROM oauth_refresh_tokens r WHERE r.access_token_id = t.id) AS "oauth!"
             FROM personal_access_tokens t
            WHERE t.user_id = $1 AND t.mcp_used_at IS NOT NULL AND NOT t.revoked
              AND (t.expires_at IS NULL OR t.expires_at > now() OR EXISTS (
                  SELECT 1 FROM oauth_refresh_tokens r
                   WHERE r.access_token_id = t.id AND r.expires_at >= now() AND r.used_at IS NULL))
            ORDER BY t.mcp_used_at DESC"#,
        user_id
    )
    .fetch_all(e)
    .await
}

/// The last `per_token` calls of each of these tokens, the most recent first,
/// with their project's path (the caller hides one the owner may no longer see).
pub async fn recent_calls(e: impl PgExecutor<'_>, token_ids: &[i64], per_token: i64) -> Result<Vec<McpCall>> {
    sqlx::query_as!(
        McpCall,
        r#"SELECT c.id AS "id!", c.token_id AS "token_id!", c.tool AS "tool!", r.path AS "project?", c.project_id, c.target AS "target!", c.write AS "write!",
                  c.ok AS "ok!", c.at AS "at!"
             FROM unnest($1::bigint[]) AS tok(id)
             CROSS JOIN LATERAL (
                 SELECT * FROM mcp_calls WHERE token_id = tok.id ORDER BY id DESC LIMIT $2
             ) c
             LEFT JOIN routes r ON r.source_type = 'project' AND r.source_id = c.project_id
            ORDER BY c.at DESC"#,
        token_ids,
        per_token
    )
    .fetch_all(e)
    .await
}

/// A token's calls before the call `before` (all its last ones without it), the most
/// recent first, at most `limit`.
pub async fn calls_page(e: impl PgExecutor<'_>, token_id: i64, before: Option<i64>, limit: i64) -> Result<Vec<McpCall>> {
    sqlx::query_as!(
        McpCall,
        r#"SELECT c.id, c.token_id, c.tool, r.path AS "project?", c.project_id, c.target, c.write, c.ok, c.at
             FROM mcp_calls c
             LEFT JOIN routes r ON r.source_type = 'project' AND r.source_id = c.project_id
            WHERE c.token_id = $1 AND ($2::bigint IS NULL OR c.id < $2)
            ORDER BY c.id DESC
            LIMIT $3"#,
        token_id,
        before,
        limit
    )
    .fetch_all(e)
    .await
}
