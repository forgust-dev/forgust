//! Sessions at the secret storage of jobs that were lent temporary credentials (ADR-0033).

use sqlx::PgExecutor;

use crate::Result;

pub struct JobLease {
    pub id: i64,
    pub build_id: i64,
    pub token_enc: String,
    pub leases: Vec<String>,
    /// Its job still runs.
    pub held: bool,
    /// The session ended by itself.
    pub over: bool,
}

pub async fn add(
    e: impl PgExecutor<'_>,
    build_id: i64,
    token_enc: &str,
    leases: &[String],
    renew_secs: f64,
    lasts_secs: f64,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_job_leases (build_id, token_enc, leases, renew_at, ends_at)
         VALUES ($1, $2, $3, now() + make_interval(secs => $4), now() + make_interval(secs => $5))",
        build_id,
        token_enc,
        leases,
        renew_secs,
        lasts_secs
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn any_of(e: impl PgExecutor<'_>, build_id: i64) -> Result<bool> {
    sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM ci_job_leases WHERE build_id = $1) AS "any!""#, build_id).fetch_one(e).await
}

/// Those to renew, and those whose job ended (or is gone, or waits for a runner again).
pub async fn due(e: impl PgExecutor<'_>, max: i64) -> Result<Vec<JobLease>> {
    sqlx::query_as!(
        JobLease,
        r#"SELECT l.id, l.build_id, l.token_enc, l.leases, l.ends_at < now() AS "over!",
                  coalesce(b.status IN ('running', 'canceling'), false) AS "held!"
           FROM ci_job_leases l LEFT JOIN ci_builds b ON b.id = l.build_id
           WHERE l.renew_at <= now() OR l.ends_at < now() OR coalesce(b.status NOT IN ('running', 'canceling'), true)
           ORDER BY l.renew_at LIMIT $1"#,
        max
    )
    .fetch_all(e)
    .await
}

pub async fn renewed(e: impl PgExecutor<'_>, id: i64, leases: &[String], renew_secs: f64, lasts_secs: f64) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_job_leases SET leases = $2, renew_at = now() + make_interval(secs => $3), ends_at = now() + make_interval(secs => $4)
         WHERE id = $1",
        id,
        leases,
        renew_secs,
        lasts_secs
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM ci_job_leases WHERE id = $1", id).execute(e).await?;
    Ok(())
}

pub struct LeaseCounts {
    /// Running jobs that hold temporary credentials.
    pub held: i64,
    /// Jobs that ended minutes ago (or are gone) and whose credentials are not revoked yet.
    pub unrevoked: i64,
}

pub async fn counts(e: impl PgExecutor<'_>) -> Result<LeaseCounts> {
    sqlx::query_as!(
        LeaseCounts,
        r#"SELECT count(DISTINCT l.build_id) FILTER (WHERE b.status IN ('running', 'canceling')) AS "held!",
                  count(DISTINCT l.build_id) FILTER (WHERE l.ends_at > now()
                      AND (b.id IS NULL OR (b.status NOT IN ('running', 'canceling') AND b.finished_at < now() - interval '2 minutes'))) AS "unrevoked!"
           FROM ci_job_leases l LEFT JOIN ci_builds b ON b.id = l.build_id"#
    )
    .fetch_one(e)
    .await
}
