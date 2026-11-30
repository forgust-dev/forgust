//! A project's analytics (FOR-32, FOR-41): its health from issues, merge
//! requests and releases, its CI, its coverage over time. The same numbers
//! for every viewer who can read the project's code (see `forgust_db::analytics`
//! and `forgust_db::analytics_ci` for what is counted).

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{Duration, Utc};
use forgust_db::analytics::ProjectHealth;
use forgust_db::analytics_ci::{CiAnalytics, CoverageHistory, REF_KINDS};
use serde::Deserialize;
use utoipa::IntoParams;

use super::project_for;
use crate::auth::Viewer;
use crate::auth::authz::ProjectAction;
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
    Ok(Json(forgust_db::analytics::project_health(&state.db, p.id, since).await?))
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
