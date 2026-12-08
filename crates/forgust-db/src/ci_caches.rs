//! What Forgust runners send straight to the blob store: uploads until the
//! runner says they're done, and the caches of workflow jobs shared between
//! runners.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgExecutor};

use crate::Result;

/// An upload a runner was told where to send.
#[derive(Debug, Clone)]
pub struct Upload {
    pub id: i64,
    pub build_id: i64,
    /// `artifact` or `cache`.
    pub kind: String,
    /// What the runner said it is (type, format, key, hash…).
    pub meta: serde_json::Value,
    pub blob_key: String,
    /// The size the runner announced, and was allowed.
    pub size: i64,
}

pub async fn create_upload(
    e: impl PgExecutor<'_>,
    build_id: i64,
    kind: &str,
    meta: &serde_json::Value,
    blob_key: &str,
    size: i64,
) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO ci_runner_uploads (build_id, kind, meta, blob_key, size) VALUES ($1, $2, $3, $4, $5) RETURNING id",
        build_id,
        kind,
        meta,
        blob_key,
        size
    )
    .fetch_one(e)
    .await
}

/// The upload `id` of the job, if it's still waiting.
pub async fn upload(e: impl PgExecutor<'_>, id: i64, build_id: i64) -> Result<Option<Upload>> {
    sqlx::query_as!(
        Upload,
        "SELECT id, build_id, kind, meta, blob_key, size FROM ci_runner_uploads WHERE id = $1 AND build_id = $2",
        id,
        build_id
    )
    .fetch_optional(e)
    .await
}

/// Forget a finished upload: its blob now belongs to an artifact or a cache.
pub async fn finish_upload(c: &mut PgConnection, id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM ci_runner_uploads WHERE id = $1", id).execute(c).await?;
    Ok(())
}

/// Drop uploads never finished within `older_than_secs`, queueing their blobs
/// for deletion unless an artifact or a cache holds one (the server stopped
/// between keeping it and forgetting the upload). How many.
pub async fn sweep_uploads(e: impl PgExecutor<'_>, older_than_secs: i64) -> Result<u64> {
    let n = sqlx::query_scalar!(
        r#"WITH gone AS (DELETE FROM ci_runner_uploads WHERE created_at < now() - make_interval(secs => $1) RETURNING blob_key),
                queued AS (INSERT INTO blob_deletions (blob_key)
                           SELECT g.blob_key FROM gone g
                            WHERE NOT EXISTS (SELECT 1 FROM ci_job_artifacts a WHERE a.blob_key = g.blob_key)
                              AND NOT EXISTS (SELECT 1 FROM ci_caches c WHERE c.blob_key = g.blob_key)
                           RETURNING 1)
           SELECT count(*) AS "n!" FROM queued"#,
        older_than_secs as f64
    )
    .fetch_one(e)
    .await?;
    Ok(n as u64)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cache {
    pub blob_key: String,
    pub size: i64,
    pub sha256: String,
    pub used_at: DateTime<Utc>,
}

/// The project's cache `key`, marked as used now.
pub async fn use_cache(e: impl PgExecutor<'_>, project_id: i64, key: &str) -> Result<Option<Cache>> {
    sqlx::query_as!(
        Cache,
        "UPDATE ci_caches SET used_at = now() WHERE project_id = $1 AND key = $2 RETURNING blob_key, size, sha256, used_at",
        project_id,
        key
    )
    .fetch_optional(e)
    .await
}

/// The cache's hash, without marking it used (a runner about to save the same one).
pub async fn cache_sha256(e: impl PgExecutor<'_>, project_id: i64, key: &str) -> Result<Option<String>> {
    sqlx::query_scalar!("SELECT sha256 FROM ci_caches WHERE project_id = $1 AND key = $2", project_id, key).fetch_optional(e).await
}

/// Keep `blob_key` as the project's cache `key`; a cache it replaces has its
/// blob queued for deletion (by a trigger).
pub async fn put_cache(c: &mut PgConnection, project_id: i64, key: &str, blob_key: &str, size: i64, sha256: &str) -> Result<()> {
    sqlx::query!(
        r#"INSERT INTO ci_caches (project_id, key, blob_key, size, sha256) VALUES ($1, $2, $3, $4, $5)
           ON CONFLICT (project_id, key) DO UPDATE
              SET blob_key = excluded.blob_key, size = excluded.size, sha256 = excluded.sha256,
                  created_at = now(), used_at = now()"#,
        project_id,
        key,
        blob_key,
        size,
        sha256
    )
    .execute(c)
    .await?;
    Ok(())
}

/// Drop the project's least recently used caches until they keep at most
/// `max_bytes`. How many went.
pub async fn evict(e: impl PgExecutor<'_>, project_id: i64, max_bytes: i64) -> Result<u64> {
    let r = sqlx::query!(
        r#"DELETE FROM ci_caches WHERE id IN (
             SELECT id FROM (SELECT id, (sum(size) OVER (ORDER BY used_at DESC, id DESC))::bigint AS kept
                               FROM ci_caches WHERE project_id = $1) c
              WHERE kept > $2)"#,
        project_id,
        max_bytes
    )
    .execute(e)
    .await?;
    Ok(r.rows_affected())
}

/// Drop caches unused for `days`. How many went.
pub async fn drop_unused(e: impl PgExecutor<'_>, days: i32) -> Result<u64> {
    let r = sqlx::query!("DELETE FROM ci_caches WHERE used_at < now() - make_interval(days => $1)", days).execute(e).await?;
    Ok(r.rows_affected())
}

/// What the project's shared caches keep.
pub async fn cache_bytes(e: impl PgExecutor<'_>, project_id: i64) -> Result<i64> {
    sqlx::query_scalar!(r#"SELECT coalesce(sum(size), 0)::bigint AS "b!" FROM ci_caches WHERE project_id = $1"#, project_id)
        .fetch_one(e)
        .await
}

/// What a transfer step of a job moved, as its runner reported.
pub struct NewTransfer<'a> {
    pub step: &'a str,
    /// `cache_restore`, `cache_save`, `artifacts_download` or `artifacts_upload`.
    pub kind: &'a str,
    pub cache_key: Option<&'a str>,
    /// `hit_host`, `hit_shared`, `miss`, `done`, `empty` or `failed`.
    pub outcome: &'a str,
    pub bytes: i64,
    pub files: i64,
}

/// Keep a job's transfer report, once per step (a runner sends them again
/// after a reconnect).
pub async fn add_transfer(e: impl PgExecutor<'_>, build_id: i64, t: NewTransfer<'_>) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_build_transfers (build_id, step, project_id, kind, cache_key, outcome, bytes, files)
         SELECT id, $2, project_id, $3, $4, $5, $6, $7 FROM ci_builds WHERE id = $1
         ON CONFLICT (build_id, step) DO NOTHING",
        build_id,
        t.step,
        t.kind,
        t.cache_key,
        t.outcome,
        t.bytes,
        t.files
    )
    .execute(e)
    .await?;
    Ok(())
}
