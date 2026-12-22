//! The keys Forgust signed commits with (ADR-0033).

use sqlx::PgExecutor;

use crate::Result;

pub async fn add(e: impl PgExecutor<'_>, fingerprint: &str) -> Result<()> {
    sqlx::query!("INSERT INTO commit_signing_keys (fingerprint) VALUES ($1) ON CONFLICT DO NOTHING", fingerprint).execute(e).await?;
    Ok(())
}

pub async fn is_ours(e: impl PgExecutor<'_>, fingerprint: &str) -> Result<bool> {
    sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM commit_signing_keys WHERE fingerprint = $1) AS "ours!""#, fingerprint)
        .fetch_one(e)
        .await
}
