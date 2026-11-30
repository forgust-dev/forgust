//! Projects whose analytics show in the instance's Prometheus metrics (opt-in
//! per project), and the numbers a scheduled job worked out for them.

use serde::{Deserialize, Serialize};
use sqlx::PgExecutor;

use crate::Result;

/// One number of a project: `forgust_project_<name>{project="…", <labels>} <value>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub name: String,
    #[serde(default)]
    pub labels: Vec<(String, String)>,
    pub value: f64,
}

pub async fn enabled(e: impl PgExecutor<'_>, project_id: i64) -> Result<bool> {
    Ok(sqlx::query_scalar!("SELECT metrics_export FROM projects WHERE id = $1", project_id).fetch_optional(e).await?.unwrap_or(false))
}

/// Turn the export on or off; off forgets the numbers at once. Returns whether it changed.
pub async fn set_enabled(conn: &mut sqlx::PgConnection, project_id: i64, on: bool) -> Result<bool> {
    let changed = sqlx::query!("UPDATE projects SET metrics_export = $2 WHERE id = $1 AND metrics_export <> $2", project_id, on)
        .execute(&mut *conn)
        .await?
        .rows_affected()
        > 0;
    if !on {
        sqlx::query!("DELETE FROM project_metrics WHERE project_id = $1", project_id).execute(&mut *conn).await?;
    }
    Ok(changed)
}

/// The projects that export, at most `limit`, longest without numbers first.
pub async fn exporting(e: impl PgExecutor<'_>, limit: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT p.id FROM projects p LEFT JOIN project_metrics m ON m.project_id = p.id
          WHERE p.metrics_export ORDER BY m.updated_at NULLS FIRST, p.id LIMIT $1",
        limit
    )
    .fetch_all(e)
    .await
}

pub async fn store(e: impl PgExecutor<'_>, project_id: i64, samples: &[Sample]) -> Result<()> {
    let json = serde_json::to_value(samples).unwrap_or_default();
    sqlx::query!(
        "INSERT INTO project_metrics (project_id, samples) SELECT id, $2 FROM projects WHERE id = $1 AND metrics_export
         ON CONFLICT (project_id) DO UPDATE SET samples = $2, updated_at = now()",
        project_id,
        json
    )
    .execute(e)
    .await?;
    Ok(())
}

/// The numbers to show: of every project that still exports, with its path.
pub async fn all(e: impl PgExecutor<'_>) -> Result<Vec<(String, Vec<Sample>)>> {
    let rows = sqlx::query!(
        r#"SELECT r.path AS "path!", m.samples FROM project_metrics m
             JOIN projects p ON p.id = m.project_id AND p.metrics_export
             JOIN routes r ON r.source_type = 'project' AND r.source_id = m.project_id
            ORDER BY r.path"#
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.path, serde_json::from_value(r.samples).unwrap_or_default())).collect())
}
