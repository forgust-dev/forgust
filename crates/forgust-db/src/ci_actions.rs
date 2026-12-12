//! The functions a job's functions called by tag, pinned by its runner (those
//! its steps name are pinned in its spec).

use sqlx::PgExecutor;

use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedAction {
    pub reference: String,
    pub digest: String,
    /// A git action's repository; none for a function.
    pub url: Option<String>,
}

/// A pin a runner made while the job ran; the first one stays, and a job
/// keeps at most `max`.
pub async fn add(e: impl PgExecutor<'_>, build_id: i64, reference: &str, digest: &str, url: Option<&str>, max: i64) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_build_actions (build_id, reference, digest, url)
         SELECT $1, $2, $3, $4 WHERE (SELECT count(*) FROM ci_build_actions WHERE build_id = $1) < $5
         ON CONFLICT (build_id, reference) DO NOTHING",
        build_id,
        reference,
        digest,
        url,
        max
    )
    .execute(e)
    .await?;
    Ok(())
}

/// The pins the runner made while `build_id` ran, in the order it made them.
pub async fn of_build(e: impl PgExecutor<'_>, build_id: i64) -> Result<Vec<PinnedAction>> {
    let rows = sqlx::query_as!(
        PinnedAction,
        "SELECT reference, digest, url FROM ci_build_actions WHERE build_id = $1 ORDER BY created_at, reference",
        build_id
    )
    .fetch_all(e)
    .await?;
    Ok(rows)
}

/// `url` at `sha` was pinned: remember where that commit comes from.
pub async fn repo_pinned(e: impl PgExecutor<'_>, url: &str, sha: &str) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_action_repos (url, sha) VALUES ($1, $2)
         ON CONFLICT (url, sha) DO UPDATE SET last_used_at = now()",
        url,
        sha
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Whether `url` at `sha` was pinned (Some), and whether the server keeps
/// a copy of it.
pub async fn repo(e: impl PgExecutor<'_>, url: &str, sha: &str) -> Result<Option<bool>> {
    let row = sqlx::query_scalar!(r#"SELECT bytes IS NOT NULL AS "fetched!" FROM ci_action_repos WHERE url = $1 AND sha = $2"#, url, sha)
        .fetch_optional(e)
        .await?;
    Ok(row)
}

/// The server's copy of `url` at `sha` is in the blob store, `bytes` large.
pub async fn repo_fetched(e: impl PgExecutor<'_>, url: &str, sha: &str, bytes: i64) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_action_repos (url, sha, bytes) VALUES ($1, $2, $3)
         ON CONFLICT (url, sha) DO UPDATE SET bytes = $3, last_used_at = now()",
        url,
        sha,
        bytes
    )
    .execute(e)
    .await?;
    Ok(())
}

/// The server's copy of `url` at `sha` is gone from the blob store.
pub async fn repo_lost(e: impl PgExecutor<'_>, url: &str, sha: &str) -> Result<()> {
    sqlx::query!("UPDATE ci_action_repos SET bytes = NULL WHERE url = $1 AND sha = $2", url, sha).execute(e).await?;
    Ok(())
}

/// A runner downloads the copy of `url` at `sha`.
pub async fn repo_used(e: impl PgExecutor<'_>, url: &str, sha: &str) -> Result<()> {
    sqlx::query!("UPDATE ci_action_repos SET last_used_at = now() WHERE url = $1 AND sha = $2", url, sha).execute(e).await?;
    Ok(())
}

/// The copies to drop so the others take at most `max_bytes`, least
/// recently used first, as (url, sha); their rows forget the copy (the pin
/// stays).
pub async fn evict_repos(e: impl PgExecutor<'_>, max_bytes: i64) -> Result<Vec<(String, String)>> {
    let rows = sqlx::query!(
        r#"WITH sized AS (
             SELECT url, sha, (sum(bytes) OVER (ORDER BY last_used_at DESC, url, sha))::bigint AS running
               FROM ci_action_repos WHERE bytes IS NOT NULL
           )
           UPDATE ci_action_repos r SET bytes = NULL
             FROM sized o
            WHERE r.url = o.url AND r.sha = o.sha AND o.running > $1::bigint
         RETURNING r.url, r.sha"#,
        max_bytes
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.url, r.sha)).collect())
}
