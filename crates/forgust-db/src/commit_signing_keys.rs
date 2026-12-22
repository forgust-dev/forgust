//! The keys Forgust signed commits with (ADR-0033).

use sqlx::PgExecutor;

use crate::Result;

pub async fn add(e: impl PgExecutor<'_>, fingerprint: &str) -> Result<()> {
    sqlx::query!("INSERT INTO commit_signing_keys (fingerprint) VALUES ($1) ON CONFLICT DO NOTHING", fingerprint).execute(e).await?;
    Ok(())
}

pub async fn all(e: impl PgExecutor<'_>) -> Result<Vec<String>> {
    sqlx::query_scalar!("SELECT fingerprint FROM commit_signing_keys").fetch_all(e).await
}
