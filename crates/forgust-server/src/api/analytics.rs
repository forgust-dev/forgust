//! A project's analytics (FOR-32, FOR-41): its health from issues, merge
//! requests and releases. The same numbers for every viewer who can read
//! the project's code (see `forgust_db::analytics` for what is counted).

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{Duration, Utc};
use forgust_db::analytics::ProjectHealth;
use serde::Deserialize;
use utoipa::IntoParams;

use super::project_for;
use crate::auth::Viewer;
use crate::auth::authz::ProjectAction;
use crate::error::ApiResult;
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
