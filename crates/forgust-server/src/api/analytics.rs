//! A project's analytics (FOR-32, FOR-41): its health from issues, merge
//! requests and releases. The same numbers for every viewer who can read
//! the project's code (see `forgust_db::analytics` for what is counted).

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Duration, Utc};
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
    fn since(&self) -> DateTime<Utc> {
        since(self.days)
    }
}

/// The start of a period of `days` up to now (7 to 365, 90 by default).
fn since(days: Option<i64>) -> DateTime<Utc> {
    Utc::now() - Duration::days(days.unwrap_or(90).clamp(7, MAX_DAYS))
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
    let since = q.since();
    Ok(Json(forgust_db::analytics::project_health(&state.db, p.id, since).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_defaults_and_bounds() {
        let days = |d: Option<i64>| {
            let start = since(d);
            (Utc::now() - start).num_days()
        };
        assert_eq!(days(None), 90);
        assert_eq!(days(Some(1)), 7);
        assert_eq!(days(Some(30)), 30);
        assert_eq!(days(Some(10_000)), MAX_DAYS);
    }
}
