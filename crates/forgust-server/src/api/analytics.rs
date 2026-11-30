//! A project's analytics (FOR-32, FOR-41): its health from issues, merge
//! requests and releases, its CI, its coverage over time. The same numbers
//! for every viewer who can read the project's code (see `forgust_db::analytics`
//! and `forgust_db::analytics_ci` for what is counted).

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{Duration, Utc};
use forgust_db::analytics::{ProjectHealth, ProjectSummary};
use forgust_db::analytics_ci::{CiAnalytics, CoverageHistory, REF_KINDS};
use forgust_db::analytics_people::Contributors;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{group_for, project_for};
use crate::auth::authz::{GroupAction, ProjectAction};
use crate::auth::{SignedIn, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// The longest period asked for, in days.
const MAX_DAYS: i64 = 365;

#[derive(Deserialize, IntoParams)]
pub struct PeriodQuery {
    /// The period, in days up to now: 7 to 365 (90 by default).
    pub days: Option<i64>,
}

impl PeriodQuery {
    fn days(&self) -> i64 {
        self.days.unwrap_or(90).clamp(7, MAX_DAYS)
    }
}

/// A project's health over a period: time to first response and to first review, time to merge, open issues and merge requests by age, activity per week, release cadence. Confidential issues, internal notes and what bots wrote are left out.
#[utoipa::path(get, path = "/api/v1/projects/{id}/analytics/health", params(PeriodQuery), responses((status = 200, body = ProjectHealth)), tag = "projects")]
pub async fn project_health(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<PeriodQuery>,
) -> ApiResult<Json<ProjectHealth>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let since = Utc::now() - Duration::days(q.days());
    Ok(Json(forgust_db::analytics::project_health(&state.db, &[p.id], since).await?))
}

/// A project's contributors over a period: commit authors of the default branch (new, returning, the fewest who wrote half the commits), active authors per week, reviewers, and how long merged work waited for a release (all of it, and fixes). The commits are counted in the background: right after an upgrade or a first push, `counted` is false and a count is on its way.
#[utoipa::path(get, path = "/api/v1/projects/{id}/analytics/contributors", params(PeriodQuery), responses((status = 200, body = Contributors)), tag = "projects")]
pub async fn project_contributors(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<PeriodQuery>,
) -> ApiResult<Json<Contributors>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    // never counted, or counted on another branch: count now (the page asks again)
    let rollup = forgust_db::analytics_people::rollup_state(&state.db, p.id).await?;
    if rollup.is_none_or(|r| r.branch != p.default_branch.clone().unwrap_or_default()) {
        crate::services::contributors::queue(&state, p.id).await;
    }
    let since = Utc::now() - Duration::days(q.days());
    Ok(Json(forgust_db::analytics_people::contributors(&state.db, &[p.id], since).await?))
}

#[derive(Deserialize, IntoParams)]
pub struct CiQuery {
    /// The period, in days up to now: 7 to 365 (90 by default).
    pub days: Option<i64>,
    /// `all` (default), `default` (the default branch), `merge_request`, `tag` or `other` (the other branches).
    pub ref_kind: Option<String>,
}

/// A project's CI over a period: pipeline durations (median, 95th percentile) and outcomes per week, the jobs that run most with their failures and durations, stage durations, how long jobs wait for a runner by tags, artifact bytes per week. Forgust's own pipelines and child pipelines are left out; a job counts by its latest attempt.
#[utoipa::path(get, path = "/api/v1/projects/{id}/analytics/ci", params(CiQuery), responses((status = 200, body = CiAnalytics)), tag = "projects")]
pub async fn project_ci(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<CiQuery>,
) -> ApiResult<Json<CiAnalytics>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let kind = q.ref_kind.as_deref().unwrap_or("all");
    if !REF_KINDS.contains(&kind) {
        return Err(ApiError::bad("ref_kind must be all, default, merge_request, tag or other"));
    }
    let since = Utc::now() - Duration::days(PeriodQuery { days: q.days }.days());
    Ok(Json(forgust_db::analytics_ci::ci_analytics(&state.db, &[p.id], since, kind).await?))
}

/// A project's coverage over a period: per day, the last finished pipeline of the default branch with a coverage (the average its jobs read from their logs, and the lines of its coverage reports), each job's when several report one, and the newest tags'.
#[utoipa::path(get, path = "/api/v1/projects/{id}/analytics/coverage", params(PeriodQuery), responses((status = 200, body = CoverageHistory)), tag = "projects")]
pub async fn project_coverage(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<PeriodQuery>,
) -> ApiResult<Json<CoverageHistory>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let since = Utc::now() - Duration::days(q.days());
    Ok(Json(forgust_db::analytics_ci::coverage_history(&state.db, p.id, since).await?))
}

#[derive(Serialize, ToSchema)]
pub struct MetricsExport {
    /// The project's analytics are in the instance's Prometheus metrics.
    pub enabled: bool,
    /// The instance serves `/metrics` (`[telemetry] metrics`).
    pub available: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct MetricsExportBody {
    pub enabled: bool,
}

/// Whether the project's analytics are in the instance's Prometheus metrics (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/analytics/metrics", responses((status = 200, body = MetricsExport)), tag = "projects")]
pub async fn metrics_export(
    State(state): State<AppState>,
    SignedIn(_, v): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<MetricsExport>> {
    let p = project_for(&state, &v, &id, ProjectAction::Admin).await?;
    Ok(Json(MetricsExport { enabled: forgust_db::project_metrics::enabled(&state.db, p.id).await?, available: state.metrics.is_some() }))
}

/// Put the project's analytics in the instance's Prometheus metrics, or take them out (Maintainers): gauges labelled with the project's path, over the last 30 days, worked out every 15 minutes. Whoever reads `/metrics` sees them, so they are off by default.
#[utoipa::path(put, path = "/api/v1/projects/{id}/analytics/metrics", request_body = MetricsExportBody, responses((status = 200, body = MetricsExport)), tag = "projects")]
pub async fn set_metrics_export(
    State(state): State<AppState>,
    SignedIn(_, v): SignedIn,
    Path(id): Path<String>,
    Json(body): Json<MetricsExportBody>,
) -> ApiResult<Json<MetricsExport>> {
    let p = project_for(&state, &v, &id, ProjectAction::Admin).await?;
    let mut tx = state.db.begin().await?;
    let changed = forgust_db::project_metrics::set_enabled(&mut tx, p.id, body.enabled).await?;
    if changed && body.enabled {
        // its numbers now, not at the next run
        state
            .jobs
            .enqueue(&mut tx, crate::jobs::RefreshProjectMetrics { project_id: Some(p.id) }.request())
            .await
            .map_err(ApiError::Internal)?;
    }
    tx.commit().await?;
    if changed {
        let action = if body.enabled { "analytics_metrics_enabled" } else { "analytics_metrics_disabled" };
        crate::services::audit(&state, &v, action, Some(("project", p.id)), serde_json::json!({}), None).await;
    }
    Ok(Json(MetricsExport { enabled: body.enabled, available: state.metrics.is_some() }))
}

// ------------------------------------------------------------------ groups

/// The most projects a group's analytics count: the most active ones.
const MAX_GROUP_PROJECTS: usize = 200;

/// The projects of a group and of its subgroups whose code the viewer may read
/// (at most [`MAX_GROUP_PROJECTS`], the most active), and whether there were more.
async fn group_projects(state: &AppState, v: &crate::auth::Principal, id: &str) -> ApiResult<(Vec<i64>, bool)> {
    let ns = group_for(state, v, id, GroupAction::Read).await?;
    let list = forgust_db::projects::in_subtree_visible(
        &state.db,
        ns.id,
        v.direct_user().map(|u| u.id),
        v.is_admin(),
        v.sees_internal(),
        MAX_GROUP_PROJECTS as i64 * 2,
    )
    .await?;
    let mut ids = Vec::new();
    for p in &list {
        if crate::auth::authz::can_project(state, v, ProjectAction::ReadCode, p).await? {
            ids.push(p.id);
        }
    }
    let more = ids.len() > MAX_GROUP_PROJECTS || list.len() as i64 >= MAX_GROUP_PROJECTS as i64 * 2;
    ids.truncate(MAX_GROUP_PROJECTS);
    Ok((ids, more))
}

/// A group's health over a period, across its projects and those of its subgroups whose code the viewer may read (the same numbers as a project's).
#[utoipa::path(get, path = "/api/v1/groups/{id}/analytics/health", params(PeriodQuery), responses((status = 200, body = ProjectHealth)), tag = "groups")]
pub async fn group_health(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<PeriodQuery>,
) -> ApiResult<Json<ProjectHealth>> {
    let (ids, _) = group_projects(&state, &v, &id).await?;
    let since = Utc::now() - Duration::days(q.days());
    Ok(Json(forgust_db::analytics::project_health(&state.db, &ids, since).await?))
}

/// A group's CI over a period, across its projects and those of its subgroups whose code the viewer may read.
#[utoipa::path(get, path = "/api/v1/groups/{id}/analytics/ci", params(CiQuery), responses((status = 200, body = CiAnalytics)), tag = "groups")]
pub async fn group_ci(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<CiQuery>,
) -> ApiResult<Json<CiAnalytics>> {
    let (ids, _) = group_projects(&state, &v, &id).await?;
    let kind = q.ref_kind.as_deref().unwrap_or("all");
    if !REF_KINDS.contains(&kind) {
        return Err(ApiError::bad("ref_kind must be all, default, merge_request, tag or other"));
    }
    let since = Utc::now() - Duration::days(PeriodQuery { days: q.days }.days());
    Ok(Json(forgust_db::analytics_ci::ci_analytics(&state.db, &ids, since, kind).await?))
}

/// A group's contributors over a period, across its projects and those of its subgroups whose code the viewer may read: one person per commit email across projects.
#[utoipa::path(get, path = "/api/v1/groups/{id}/analytics/contributors", params(PeriodQuery), responses((status = 200, body = Contributors)), tag = "groups")]
pub async fn group_contributors(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<PeriodQuery>,
) -> ApiResult<Json<Contributors>> {
    let (ids, _) = group_projects(&state, &v, &id).await?;
    for p in forgust_db::analytics_people::never_counted(&state.db, &ids).await? {
        crate::services::contributors::queue(&state, p).await;
    }
    let since = Utc::now() - Duration::days(q.days());
    Ok(Json(forgust_db::analytics_people::contributors(&state.db, &ids, since).await?))
}

#[derive(Serialize, ToSchema)]
pub struct GroupProjects {
    pub projects: Vec<ProjectSummary>,
    /// The group has more projects than its analytics count: only the most active are.
    pub truncated: bool,
}

/// A group's projects side by side over a period: merges and time to merge, open issues and merge requests, pipelines, the default branch's coverage.
#[utoipa::path(get, path = "/api/v1/groups/{id}/analytics/projects", params(PeriodQuery), responses((status = 200, body = GroupProjects)), tag = "groups")]
pub async fn group_project_summaries(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<PeriodQuery>,
) -> ApiResult<Json<GroupProjects>> {
    let (ids, truncated) = group_projects(&state, &v, &id).await?;
    let since = Utc::now() - Duration::days(q.days());
    Ok(Json(GroupProjects { projects: forgust_db::analytics::project_summaries(&state.db, &ids, since).await?, truncated }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_defaults_and_bounds() {
        assert_eq!(PeriodQuery { days: None }.days(), 90);
        assert_eq!(PeriodQuery { days: Some(1) }.days(), 7);
        assert_eq!(PeriodQuery { days: Some(30) }.days(), 30);
        assert_eq!(PeriodQuery { days: Some(10_000) }.days(), MAX_DAYS);
    }
}
