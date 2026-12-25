//! Merge train cars.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgExecutor;

use crate::Result;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Car {
    pub id: i64,
    pub project_id: i64,
    pub target_branch: String,
    pub merge_request_id: i64,
    pub iid: i64,
    pub title: String,
    pub user_id: Option<i64>,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub train_sha: Option<String>,
    pub pipeline_id: Option<i64>,
    pub pipeline_status: Option<String>,
    /// Merges as one squashed commit on the target, not a merge commit.
    pub squash: bool,
    /// Lands as its own commits rebased onto what is ahead (rebase /
    /// fast-forward), not a merge commit.
    pub rebase: bool,
    /// Deletes the source branch once merged.
    pub remove_source_branch: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A train in order (the first car merges next); every train of the project
/// when `target` is None.
pub async fn cars(e: impl PgExecutor<'_>, project_id: i64, target: Option<&str>) -> Result<Vec<Car>> {
    Ok(sqlx::query_as!(
        CarRow,
        r#"SELECT c.id, c.project_id, c.target_branch, c.merge_request_id, m.iid, m.title, c.user_id, c.base_sha, c.head_sha,
                  c.train_sha, c.pipeline_id, c.squash, c.rebase, c.remove_source_branch, c.created_at, c.updated_at,
                  ARRAY(SELECT DISTINCT ON (coalesce(q.workflow_file, ''))
                               merge_status_of(q.status, q.follow_ups_due)
                          FROM ci_pipelines q
                         WHERE c.pipeline_id IS NOT NULL AND q.merge_request_id = c.merge_request_id AND q.sha = c.train_sha
                           AND q.source IN ('merge_request_event', 'workflow')
                         ORDER BY coalesce(q.workflow_file, ''), q.id DESC) AS "pipeline_statuses!"
             FROM merge_train_cars c JOIN merge_requests m ON m.id = c.merge_request_id
            WHERE c.project_id = $1 AND ($2::text IS NULL OR c.target_branch = $2) ORDER BY c.target_branch, c.id"#,
        project_id,
        target
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(Car::from)
    .collect())
}

pub async fn of_mr(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<Option<Car>> {
    Ok(sqlx::query_as!(
        CarRow,
        r#"SELECT c.id, c.project_id, c.target_branch, c.merge_request_id, m.iid, m.title, c.user_id, c.base_sha, c.head_sha,
                  c.train_sha, c.pipeline_id, c.squash, c.rebase, c.remove_source_branch, c.created_at, c.updated_at,
                  ARRAY(SELECT DISTINCT ON (coalesce(q.workflow_file, ''))
                               merge_status_of(q.status, q.follow_ups_due)
                          FROM ci_pipelines q
                         WHERE c.pipeline_id IS NOT NULL AND q.merge_request_id = c.merge_request_id AND q.sha = c.train_sha
                           AND q.source IN ('merge_request_event', 'workflow')
                         ORDER BY coalesce(q.workflow_file, ''), q.id DESC) AS "pipeline_statuses!"
             FROM merge_train_cars c JOIN merge_requests m ON m.id = c.merge_request_id
            WHERE c.merge_request_id = $1"#,
        merge_request_id
    )
    .fetch_optional(e)
    .await?
    .map(Car::from))
}

/// A car as read: the statuses of its train commit's pipelines, one per
/// workflow, make its `pipeline_status` (as in [`crate::ci::ci_for_merge_request`]).
struct CarRow {
    id: i64,
    project_id: i64,
    target_branch: String,
    merge_request_id: i64,
    iid: i64,
    title: String,
    user_id: Option<i64>,
    base_sha: Option<String>,
    head_sha: Option<String>,
    train_sha: Option<String>,
    pipeline_id: Option<i64>,
    squash: bool,
    rebase: bool,
    remove_source_branch: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    pipeline_statuses: Vec<String>,
}

impl From<CarRow> for Car {
    fn from(r: CarRow) -> Self {
        // every workflow's pipeline of the train commit must pass
        let pipeline_status = crate::ci::combined_status(r.pipeline_statuses.iter().map(String::as_str)).map(str::to_owned);
        Car {
            id: r.id,
            project_id: r.project_id,
            target_branch: r.target_branch,
            merge_request_id: r.merge_request_id,
            iid: r.iid,
            title: r.title,
            user_id: r.user_id,
            base_sha: r.base_sha,
            head_sha: r.head_sha,
            train_sha: r.train_sha,
            pipeline_id: r.pipeline_id,
            pipeline_status,
            squash: r.squash,
            rebase: r.rebase,
            remove_source_branch: r.remove_source_branch,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

/// The car whose train commit this pipeline tests (any of its workflows').
pub async fn of_pipeline(e: impl PgExecutor<'_>, pipeline_id: i64) -> Result<Option<(i64, String)>> {
    Ok(sqlx::query!(
        "SELECT c.project_id, c.target_branch FROM merge_train_cars c
           JOIN ci_pipelines p ON p.merge_request_id = c.merge_request_id AND p.sha = c.train_sha
          WHERE p.id = $1 AND p.source IN ('merge_request_event', 'workflow') AND c.pipeline_id IS NOT NULL",
        pipeline_id
    )
    .fetch_optional(e)
    .await?
    .map(|r| (r.project_id, r.target_branch)))
}

/// The pipelines a car's train commit started, one per workflow (the newest),
/// by its name.
pub async fn car_pipelines(e: impl PgExecutor<'_>, car: &Car) -> Result<Vec<crate::ci::WorkflowPipeline>> {
    let (Some(_), Some(sha)) = (car.pipeline_id, &car.train_sha) else { return Ok(vec![]) };
    let pipelines = sqlx::query_as!(
        crate::ci::WorkflowPipeline,
        r#"SELECT DISTINCT ON (coalesce(workflow_file, '')) id, iid, workflow, merge_status_of(status, follow_ups_due) AS "status!" FROM ci_pipelines
            WHERE merge_request_id = $1 AND sha = $2 AND source IN ('merge_request_event', 'workflow')
            ORDER BY coalesce(workflow_file, ''), id DESC"#,
        car.merge_request_id,
        sha
    )
    .fetch_all(e)
    .await?;
    Ok(crate::ci::by_name(pipelines))
}

/// The pipelines of a car's train commit that still run.
pub async fn unfinished(e: impl PgExecutor<'_>, car: &Car) -> Result<Vec<i64>> {
    let (Some(_), Some(sha)) = (car.pipeline_id, &car.train_sha) else { return Ok(vec![]) };
    sqlx::query_scalar!(
        "SELECT id FROM ci_pipelines
          WHERE merge_request_id = $1 AND sha = $2 AND source IN ('merge_request_event', 'workflow')
            AND status NOT IN ('success', 'failed', 'canceled', 'skipped') ORDER BY id",
        car.merge_request_id,
        sha
    )
    .fetch_all(e)
    .await
}

/// Join a train (at the end); false when the MR already is on one.
/// A new car, pinned to the source head that was vetted when it was added.
/// How a car merges, chosen when it is added.
#[derive(Debug, Default, Clone, Copy)]
pub struct CarOptions {
    pub squash: bool,
    pub rebase: bool,
    pub remove_source_branch: bool,
}

pub async fn add(
    e: impl PgExecutor<'_>,
    project_id: i64,
    target: &str,
    merge_request_id: i64,
    user_id: i64,
    head_sha: &str,
    opts: CarOptions,
) -> Result<bool> {
    Ok(sqlx::query!(
        "INSERT INTO merge_train_cars (project_id, target_branch, merge_request_id, user_id, head_sha, squash, rebase, remove_source_branch)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (merge_request_id) DO NOTHING",
        project_id,
        target,
        merge_request_id,
        user_id,
        head_sha,
        opts.squash,
        opts.rebase,
        opts.remove_source_branch
    )
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

pub async fn remove(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<bool> {
    Ok(sqlx::query!("DELETE FROM merge_train_cars WHERE merge_request_id = $1", merge_request_id).execute(e).await?.rows_affected() > 0)
}

pub async fn rebuilt(e: impl PgExecutor<'_>, id: i64, base: &str, head: &str, train: &str, pipeline_id: Option<i64>) -> Result<()> {
    sqlx::query!(
        "UPDATE merge_train_cars SET base_sha = $2, head_sha = $3, train_sha = $4, pipeline_id = $5, updated_at = now() WHERE id = $1",
        id,
        base,
        head,
        train,
        pipeline_id
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn any_in(e: impl PgExecutor<'_>, project_id: i64) -> Result<bool> {
    sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM merge_train_cars WHERE project_id = $1) AS "x!""#, project_id).fetch_one(e).await
}
