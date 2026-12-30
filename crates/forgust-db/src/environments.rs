//! Environments, deployments and protected environments.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, PgExecutor};

use crate::Result;
use crate::people::UserBrief;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Environment {
    pub id: i64,
    pub project_id: i64,
    pub name: String,
    pub slug: String,
    pub external_url: Option<String>,
    pub tier: String,
    /// available, stopping or stopped.
    pub state: String,
    pub stop_build_id: Option<i64>,
    pub auto_stop_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The environment, created on its first deployment.
pub async fn ensure(e: impl PgExecutor<'_>, project_id: i64, name: &str, slug: &str, tier: &str) -> Result<Environment> {
    sqlx::query_as!(
        Environment,
        "INSERT INTO environments (project_id, name, slug, tier) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id, name) DO UPDATE SET name = EXCLUDED.name
         RETURNING id, project_id, name, slug, external_url, tier, state, stop_build_id, auto_stop_at, created_at, updated_at",
        project_id,
        name,
        slug,
        tier
    )
    .fetch_one(e)
    .await
}

pub async fn find(e: impl PgExecutor<'_>, project_id: i64, id: i64) -> Result<Option<Environment>> {
    sqlx::query_as!(
        Environment,
        "SELECT id, project_id, name, slug, external_url, tier, state, stop_build_id, auto_stop_at, created_at, updated_at
           FROM environments WHERE project_id = $1 AND id = $2",
        project_id,
        id
    )
    .fetch_optional(e)
    .await
}

pub async fn by_name(e: impl PgExecutor<'_>, project_id: i64, name: &str) -> Result<Option<Environment>> {
    sqlx::query_as!(
        Environment,
        "SELECT id, project_id, name, slug, external_url, tier, state, stop_build_id, auto_stop_at, created_at, updated_at
           FROM environments WHERE project_id = $1 AND name = $2",
        project_id,
        name
    )
    .fetch_optional(e)
    .await
}

#[derive(Debug, Clone)]
pub struct EnvironmentSummary {
    pub environment: Environment,
    /// The newest one, whatever became of it: it may wait, run or have failed.
    pub last_deployment: Option<Deployment>,
    /// Whether that one waits for someone to start its job. One that is `blocked` otherwise waits for its turn or its
    /// time, and starts by itself.
    pub to_start: bool,
    /// What runs there: the newest one that went through. None while none did, or once it is stopped.
    pub live: Option<Deployment>,
}

pub async fn list(e: &mut PgConnection, project_id: i64, state: Option<&str>) -> Result<Vec<EnvironmentSummary>> {
    let envs = sqlx::query_as!(
        Environment,
        "SELECT id, project_id, name, slug, external_url, tier, state, stop_build_id, auto_stop_at, created_at, updated_at
           FROM environments WHERE project_id = $1 AND ($2::text IS NULL OR state = $2) ORDER BY name",
        project_id,
        state
    )
    .fetch_all(&mut *e)
    .await?;
    // every environment's last deployment in one query (not one each)
    let ids: Vec<i64> = envs.iter().map(|x| x.id).collect();
    let mut last: std::collections::HashMap<i64, Deployment> = sqlx::query_as!(
        Deployment,
        r#"SELECT DISTINCT ON (d.environment_id) d.id, d.iid, d.environment_id, d.build_id, d.ref AS git_ref, d.tag, d.sha, d.status, d.user_id,
                  u.username AS "username?", d.created_at, d.finished_at
             FROM deployments d LEFT JOIN users u ON u.id = d.user_id
            WHERE d.environment_id = ANY($1) ORDER BY d.environment_id, d.id DESC"#,
        &ids
    )
    .fetch_all(&mut *e)
    .await?
    .into_iter()
    .map(|d| (d.environment_id, d))
    .collect();
    let went = |d: &Deployment| d.status == "success";
    // what runs under a newer one that did not go through
    let under: Vec<i64> =
        envs.iter().filter(|x| x.state == "available" && last.get(&x.id).is_some_and(|d| !went(d))).map(|x| x.id).collect();
    let mut live: std::collections::HashMap<i64, Deployment> = match under.is_empty() {
        true => Default::default(),
        false => sqlx::query_as!(
            Deployment,
            r#"SELECT d.id, d.iid, d.environment_id, d.build_id, d.ref AS git_ref, d.tag, d.sha, d.status, d.user_id,
                      u.username AS "username?", d.created_at, d.finished_at
                 FROM unnest($1::bigint[]) AS e(id)
                CROSS JOIN LATERAL (SELECT * FROM deployments WHERE environment_id = e.id AND status = 'success' ORDER BY id DESC LIMIT 1) d
                 LEFT JOIN users u ON u.id = d.user_id"#,
            &under
        )
        .fetch_all(&mut *e)
        .await?
        .into_iter()
        .map(|d| (d.environment_id, d))
        .collect(),
    };
    let blocked: Vec<i64> = last.values().filter(|d| d.status == "blocked").filter_map(|d| d.build_id).collect();
    let manual = match blocked.is_empty() {
        true => Vec::new(),
        false => {
            sqlx::query_scalar!("SELECT id FROM ci_builds WHERE id = ANY($1) AND status = 'manual'", &blocked).fetch_all(&mut *e).await?
        }
    };
    let summary = |environment: Environment| {
        let last_deployment = last.remove(&environment.id);
        let to_start = last_deployment.as_ref().and_then(|d| d.build_id).is_some_and(|id| manual.contains(&id));
        let newest = last_deployment.as_ref().filter(|d| environment.state == "available" && went(d)).cloned();
        EnvironmentSummary { live: newest.or_else(|| live.remove(&environment.id)), last_deployment, to_start, environment }
    };
    Ok(envs.into_iter().map(summary).collect())
}

/// What an environment runs: the commit of its last deployment that succeeded.
#[derive(Debug, Clone)]
pub struct Running {
    pub id: i64,
    pub name: String,
    pub tier: String,
    pub sha: String,
    pub deployed_at: DateTime<Utc>,
}

/// What the available environments run: those of the `production` tier, and those that run one of
/// these commits.
pub async fn running(e: impl PgExecutor<'_>, project_id: i64, commits: &[String]) -> Result<Vec<Running>> {
    sqlx::query_as!(
        Running,
        r#"SELECT e.id, e.name, e.tier, d.sha, d.at AS "deployed_at!"
             FROM environments e
            CROSS JOIN LATERAL (SELECT sha, coalesce(finished_at, created_at) AS at FROM deployments
                                 WHERE environment_id = e.id AND status = 'success' ORDER BY id DESC LIMIT 1) d
            WHERE e.project_id = $1 AND e.state = 'available' AND (e.tier = 'production' OR d.sha = ANY($2))
            ORDER BY e.name"#,
        project_id,
        commits
    )
    .fetch_all(e)
    .await
}

/// A deployment that went through.
#[derive(Debug, Clone)]
pub struct Went {
    pub environment_id: i64,
    pub sha: String,
    pub at: DateTime<Utc>,
}

/// The last `each` deployments that went through in each of these environments, the newest first.
pub async fn went(e: impl PgExecutor<'_>, environments: &[i64], each: i64) -> Result<Vec<Went>> {
    sqlx::query_as!(
        Went,
        r#"SELECT e.id AS "environment_id!", d.sha, d.at AS "at!"
             FROM unnest($1::bigint[]) AS e(id)
            CROSS JOIN LATERAL (SELECT id, sha, coalesce(finished_at, created_at) AS at FROM deployments
                                 WHERE environment_id = e.id AND status = 'success' ORDER BY id DESC LIMIT $2) d
            ORDER BY e.id, d.id DESC"#,
        environments,
        each
    )
    .fetch_all(e)
    .await
}

/// A deployment that went through, or failed.
#[derive(Debug, Clone)]
pub struct Lately {
    pub environment_id: i64,
    pub iid: i64,
    pub git_ref: String,
    pub tag: bool,
    pub sha: String,
    /// It went through; else it failed.
    pub went: bool,
    pub at: DateTime<Utc>,
}

/// What was deployed in these environments since `from`, or failed to be, the oldest first, after what ran in each
/// before: among the last `each` of each.
pub async fn lately(e: impl PgExecutor<'_>, environments: &[i64], from: DateTime<Utc>, each: i64) -> Result<Vec<Lately>> {
    sqlx::query_as!(
        Lately,
        r#"WITH d AS (
               SELECT e.id AS environment_id, d.id, d.iid, d.ref, d.tag, d.sha, d.status = 'success' AS went, d.at
                 FROM unnest($1::bigint[]) AS e(id)
                CROSS JOIN LATERAL (SELECT id, iid, ref, tag, sha, status, coalesce(finished_at, created_at) AS at FROM deployments
                                     WHERE environment_id = e.id AND status IN ('success', 'failed') ORDER BY id DESC LIMIT $3) d)
           SELECT environment_id AS "environment_id!", iid AS "iid!", ref AS "git_ref!", tag AS "tag!", sha AS "sha!", went AS "went!", at AS "at!"
             FROM d
            WHERE at >= $2 OR id = (SELECT max(b.id) FROM d b WHERE b.environment_id = d.environment_id AND b.went AND b.at < $2)
            ORDER BY environment_id, id"#,
        environments,
        from,
        each
    )
    .fetch_all(e)
    .await
}

/// After a successful deployment: where it is, how to stop it, when.
pub async fn deployed(
    e: impl PgExecutor<'_>,
    id: i64,
    external_url: Option<&str>,
    stop_build_id: Option<i64>,
    auto_stop_at: Option<DateTime<Utc>>,
) -> Result<()> {
    sqlx::query!(
        "UPDATE environments SET state = 'available', external_url = COALESCE($2, external_url), stop_build_id = $3,
                auto_stop_at = $4, updated_at = now() WHERE id = $1",
        id,
        external_url,
        stop_build_id,
        auto_stop_at
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn set_state(e: impl PgExecutor<'_>, id: i64, state: &str) -> Result<()> {
    sqlx::query!(
        "UPDATE environments SET state = $2, auto_stop_at = CASE WHEN $2 = 'stopped' THEN NULL ELSE auto_stop_at END, updated_at = now()
          WHERE id = $1",
        id,
        state
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete(e: impl PgExecutor<'_>, project_id: i64, id: i64) -> Result<bool> {
    Ok(sqlx::query!("DELETE FROM environments WHERE project_id = $1 AND id = $2 AND state = 'stopped'", project_id, id)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

/// Available environments whose `auto_stop_in` has passed: (project, id).
pub async fn due_auto_stop(e: impl PgExecutor<'_>) -> Result<Vec<(i64, i64)>> {
    Ok(sqlx::query!("SELECT project_id, id FROM environments WHERE state = 'available' AND auto_stop_at <= now() LIMIT 100")
        .fetch_all(e)
        .await?
        .into_iter()
        .map(|r| (r.project_id, r.id))
        .collect())
}

// ------------------------------------------------------------------ deployments

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Deployment {
    pub id: i64,
    pub iid: i64,
    pub environment_id: i64,
    pub build_id: Option<i64>,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub tag: bool,
    pub sha: String,
    /// created, running, success, failed, canceled, skipped or blocked.
    pub status: String,
    pub user_id: Option<i64>,
    pub username: Option<String>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

pub struct NewDeployment<'a> {
    pub project_id: i64,
    pub iid: i64,
    pub environment_id: i64,
    pub build_id: i64,
    pub git_ref: &'a str,
    pub tag: bool,
    pub sha: &'a str,
    pub user_id: Option<i64>,
}

pub async fn create_deployment(e: impl PgExecutor<'_>, d: NewDeployment<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO deployments (project_id, iid, environment_id, build_id, ref, tag, sha, user_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (build_id) WHERE build_id IS NOT NULL DO UPDATE SET status = 'created' RETURNING id",
        d.project_id,
        d.iid,
        d.environment_id,
        d.build_id,
        d.git_ref,
        d.tag,
        d.sha,
        d.user_id
    )
    .fetch_one(e)
    .await
}

pub async fn deployments(e: impl PgExecutor<'_>, environment_id: i64, limit: i64) -> Result<Vec<Deployment>> {
    sqlx::query_as!(
        Deployment,
        r#"SELECT d.id, d.iid, d.environment_id, d.build_id, d.ref AS git_ref, d.tag, d.sha, d.status, d.user_id,
                  u.username AS "username?", d.created_at, d.finished_at
             FROM deployments d LEFT JOIN users u ON u.id = d.user_id
            WHERE d.environment_id = $1 ORDER BY d.id DESC LIMIT $2"#,
        environment_id,
        limit
    )
    .fetch_all(e)
    .await
}

/// One of an environment's deployments, by its number.
pub async fn deployment(e: impl PgExecutor<'_>, environment_id: i64, iid: i64) -> Result<Option<Deployment>> {
    sqlx::query_as!(
        Deployment,
        r#"SELECT d.id, d.iid, d.environment_id, d.build_id, d.ref AS git_ref, d.tag, d.sha, d.status, d.user_id,
                  u.username AS "username?", d.created_at, d.finished_at
             FROM deployments d LEFT JOIN users u ON u.id = d.user_id WHERE d.environment_id = $1 AND d.iid = $2"#,
        environment_id,
        iid
    )
    .fetch_optional(e)
    .await
}

/// What went through last in an environment: what runs there, while it is available.
pub async fn last_success(e: impl PgExecutor<'_>, environment_id: i64) -> Result<Option<Deployment>> {
    sqlx::query_as!(
        Deployment,
        r#"SELECT d.id, d.iid, d.environment_id, d.build_id, d.ref AS git_ref, d.tag, d.sha, d.status, d.user_id,
                  u.username AS "username?", d.created_at, d.finished_at
             FROM deployments d LEFT JOIN users u ON u.id = d.user_id
            WHERE d.environment_id = $1 AND d.status = 'success' ORDER BY d.id DESC LIMIT 1"#,
        environment_id
    )
    .fetch_optional(e)
    .await
}

/// Whether something is being deployed to an environment, or is about to by itself: its job runs, or waits for a runner
/// or for its turn. One that waits for someone, or for the jobs before it, leaves the place free.
pub async fn is_busy(e: impl PgExecutor<'_>, environment_id: i64) -> Result<bool> {
    let busy = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM deployments d LEFT JOIN ci_builds b ON b.id = d.build_id
                           WHERE d.environment_id = $1 AND d.status IN ('created', 'running', 'blocked')
                             AND (d.status = 'running' OR b.status IN ('pending', 'running', 'waiting_for_resource'))) AS "busy!""#,
        environment_id
    );
    busy.fetch_one(e).await
}

/// The job that made a deployment, as it was last run.
pub struct LastAttempt {
    pub deployment_id: i64,
    pub build_id: i64,
    pub status: String,
}

/// The last attempt of the job of each of these deployments: what to run again to deploy the same once more. None for
/// a job from before workflows, which cannot run any more, and for one that was deleted.
pub async fn last_attempts(e: impl PgExecutor<'_>, deployment_ids: &[i64]) -> Result<Vec<LastAttempt>> {
    sqlx::query_as!(
        LastAttempt,
        r#"SELECT d.id AS "deployment_id!", x.id AS "build_id!", x.status AS "status!"
             FROM deployments d
             JOIN ci_builds b ON b.id = d.build_id
             JOIN ci_builds x ON x.pipeline_id = b.pipeline_id AND x.name = b.name AND NOT x.retried
             LEFT JOIN ci_job_definitions f ON f.id = x.definition_id
            WHERE d.id = ANY($1) AND coalesce(x.spec, f.spec) ? 'forgust_workflow'"#,
        deployment_ids
    )
    .fetch_all(e)
    .await
}

/// The deployment a job makes, with its environment's id.
pub async fn of_build(e: impl PgExecutor<'_>, build_id: i64) -> Result<Option<Deployment>> {
    sqlx::query_as!(
        Deployment,
        r#"SELECT d.id, d.iid, d.environment_id, d.build_id, d.ref AS git_ref, d.tag, d.sha, d.status, d.user_id,
                  u.username AS "username?", d.created_at, d.finished_at
             FROM deployments d LEFT JOIN users u ON u.id = d.user_id WHERE d.build_id = $1"#,
        build_id
    )
    .fetch_optional(e)
    .await
}

pub async fn set_deployment_status(e: impl PgExecutor<'_>, id: i64, status: &str) -> Result<()> {
    sqlx::query!(
        "UPDATE deployments SET status = $2,
                finished_at = CASE WHEN $2 IN ('success', 'failed', 'canceled', 'skipped') THEN now() ELSE NULL END
          WHERE id = $1",
        id,
        status
    )
    .execute(e)
    .await?;
    Ok(())
}

// ------------------------------------------------------------------ protected environments

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ProtectedEnvironment {
    pub id: i64,
    pub name: String,
    pub deploy_access_level: i16,
}

impl ProtectedEnvironment {
    pub fn matches(&self, env: &str) -> bool {
        self.name == env || globset::Glob::new(&self.name).map(|g| g.compile_matcher().is_match(env)).unwrap_or(false)
    }
}

pub async fn protected(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<ProtectedEnvironment>> {
    sqlx::query_as!(
        ProtectedEnvironment,
        "SELECT id, name, deploy_access_level FROM protected_environments WHERE project_id = $1 ORDER BY name",
        project_id
    )
    .fetch_all(e)
    .await
}

pub async fn protect(e: impl PgExecutor<'_>, project_id: i64, name: &str, level: i16) -> Result<()> {
    sqlx::query!(
        "INSERT INTO protected_environments (project_id, name, deploy_access_level) VALUES ($1, $2, $3)
         ON CONFLICT (project_id, name) DO UPDATE SET deploy_access_level = EXCLUDED.deploy_access_level",
        project_id,
        name,
        level
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn unprotect(e: impl PgExecutor<'_>, project_id: i64, id: i64) -> Result<bool> {
    Ok(sqlx::query!("DELETE FROM protected_environments WHERE project_id = $1 AND id = $2", project_id, id)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

/// The merge request a review app shows.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Shown {
    pub iid: i64,
    pub title: String,
    /// opened, merged or closed
    pub state: String,
    pub author: Option<UserBrief>,
    /// Who wrote it where it was imported from, when they have no account here.
    pub imported_author: Option<String>,
}

/// The merge request each of these deployments shows, by its environment: the one of its pipeline, else the last one
/// made from the branch it deployed.
pub async fn shown(e: impl PgExecutor<'_>, deployment_ids: &[i64]) -> Result<Vec<(i64, Shown)>> {
    let rows = sqlx::query!(
        r#"WITH d AS (
               SELECT d.environment_id, d.project_id, d.ref, d.tag, p.merge_request_id
                 FROM deployments d LEFT JOIN ci_builds b ON b.id = d.build_id LEFT JOIN ci_pipelines p ON p.id = b.pipeline_id
                WHERE d.id = ANY($1)),
           its AS (
               SELECT environment_id, merge_request_id AS id FROM d WHERE merge_request_id IS NOT NULL
               UNION ALL
               SELECT d.environment_id, m.id FROM d JOIN merge_requests m ON m.project_id = d.project_id AND m.source_branch = d.ref
                WHERE d.merge_request_id IS NULL AND NOT d.tag)
           SELECT DISTINCT ON (its.environment_id) its.environment_id AS "environment_id!", m.iid, m.title, m.state, m.imported_author,
                  u.id AS "author_id?", u.username AS "username?", u.name AS "name?"
             FROM its JOIN merge_requests m ON m.id = its.id LEFT JOIN users u ON u.id = m.author_id
            ORDER BY its.environment_id, m.state = 'opened' DESC, m.id DESC"#,
        deployment_ids
    )
    .fetch_all(e)
    .await?;
    let author =
        |id: Option<i64>, username: Option<String>, name: Option<String>| Some(UserBrief { id: id?, username: username?, name: name? });
    let shown = |iid, title, state, author, imported_author| Shown { iid, title, state, author, imported_author };
    let rows = rows.into_iter();
    Ok(rows
        .map(|r| (r.environment_id, shown(r.iid, r.title, r.state, author(r.author_id, r.username, r.name), r.imported_author)))
        .collect())
}

/// Where deployments come from: the pipeline of their job, and its merge
/// request (as [`crate::merge_requests::of_pipeline`] finds it).
pub struct DeploymentOrigin {
    pub deployment_id: i64,
    pub pipeline_iid: Option<i64>,
    pub merge_request: Option<crate::merge_requests::MrRef>,
    /// How long its job ran, in seconds: the wait for someone to start it or for a runner apart.
    pub job_duration: Option<f64>,
    /// Whether its job waits for someone to start it.
    pub to_start: bool,
}

pub async fn origins(e: impl PgExecutor<'_>, deployment_ids: &[i64]) -> Result<Vec<DeploymentOrigin>> {
    let rows = sqlx::query!(
        r#"SELECT d.id AS "id!", p.iid AS "pipeline_iid?", m.iid AS "mr_iid?", m.title AS "mr_title?", m.state AS "mr_state?",
                  b.started_at AS "job_started_at?", b.finished_at AS "job_finished_at?",
                  coalesce(d.status = 'blocked' AND b.status = 'manual', false) AS "to_start!"
             FROM deployments d
             LEFT JOIN ci_builds b ON b.id = d.build_id
             LEFT JOIN ci_pipelines p ON p.id = b.pipeline_id
             LEFT JOIN LATERAL (
                 SELECT m.iid, m.title, m.state FROM merge_requests m
                  WHERE m.project_id = d.project_id
                    AND (m.id = p.merge_request_id
                         OR (NOT d.tag AND m.state = 'opened' AND m.source_branch = d.ref)
                         OR (m.state = 'merged' AND m.merge_commit_sha = d.sha))
                  ORDER BY (m.id = p.merge_request_id) IS TRUE DESC, m.state = 'opened' DESC, m.id DESC LIMIT 1
             ) m ON true
            WHERE d.id = ANY($1)"#,
        deployment_ids
    )
    .fetch_all(e)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| DeploymentOrigin {
            deployment_id: r.id,
            pipeline_iid: r.pipeline_iid,
            merge_request: match (r.mr_iid, r.mr_title, r.mr_state) {
                (Some(iid), Some(title), Some(state)) => Some(crate::merge_requests::MrRef { iid, title, state }),
                _ => None,
            },
            job_duration: match (r.job_started_at, r.job_finished_at) {
                (Some(start), Some(end)) => Some((end - start).num_milliseconds().max(0) as f64 / 1000.0),
                _ => None,
            },
            to_start: r.to_start,
        })
        .collect())
}
