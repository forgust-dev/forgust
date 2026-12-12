//! The functions a job's functions called by tag, pinned by its runner (those
//! its steps name are pinned in its spec).

use sqlx::PgExecutor;

use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedAction {
    pub reference: String,
    pub digest: String,
}

/// A pin a runner made while the job ran; the first one stays, and a job
/// keeps at most `max`.
pub async fn add(e: impl PgExecutor<'_>, build_id: i64, reference: &str, digest: &str, max: i64) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_build_actions (build_id, reference, digest)
         SELECT $1, $2, $3 WHERE (SELECT count(*) FROM ci_build_actions WHERE build_id = $1) < $4
         ON CONFLICT (build_id, reference) DO NOTHING",
        build_id,
        reference,
        digest,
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
        "SELECT reference, digest FROM ci_build_actions WHERE build_id = $1 ORDER BY created_at, reference",
        build_id
    )
    .fetch_all(e)
    .await?;
    Ok(rows)
}
