//! Stars: a person marks a project to find it first; the project counts them.

use sqlx::PgExecutor;

use crate::Result;

/// Star a project for a person (`true`), or take the star back; doing it twice changes nothing.
pub async fn set(e: impl PgExecutor<'_>, user_id: i64, project_id: i64, starred: bool) -> Result<()> {
    if starred {
        sqlx::query!(
            "INSERT INTO project_stars (user_id, project_id) VALUES ($1, $2) ON CONFLICT (user_id, project_id) DO NOTHING",
            user_id,
            project_id
        )
        .execute(e)
        .await?;
    } else {
        sqlx::query!("DELETE FROM project_stars WHERE user_id = $1 AND project_id = $2", user_id, project_id).execute(e).await?;
    }
    Ok(())
}

/// How many people starred a project.
pub async fn count(e: impl PgExecutor<'_>, project_id: i64) -> Result<i64> {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM project_stars WHERE project_id = $1"#, project_id).fetch_one(e).await
}

/// How many people starred each of these projects (those with none are left out).
pub async fn counts(e: impl PgExecutor<'_>, project_ids: &[i64]) -> Result<std::collections::HashMap<i64, i64>> {
    let rows = sqlx::query!(
        r#"SELECT project_id, count(*) AS "n!" FROM project_stars WHERE project_id = ANY($1) GROUP BY project_id"#,
        project_ids
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.project_id, r.n)).collect())
}

/// Whether a person starred a project.
pub async fn starred(e: impl PgExecutor<'_>, user_id: i64, project_id: i64) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM project_stars WHERE user_id = $1 AND project_id = $2) AS "starred!""#,
        user_id,
        project_id
    )
    .fetch_one(e)
    .await
}
