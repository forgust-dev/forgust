//! What needs attention in a project now, in one answer: the notes its menu shows under a
//! section (a failure, what waits, a risk, a close date, work given to you). Each part comes
//! only to whoever may read the list it is taken from, by the same rule as that list.

use axum::Json;
use axum::extract::{Path, State};
use chrono::NaiveDate;
use serde::Serialize;
use utoipa::ToSchema;

use super::project_for;
use crate::auth::Viewer;
use crate::auth::authz::{ProjectAction, allows, project_role};
use crate::error::ApiResult;
use crate::state::AppState;

/// How many open issues assigned to the viewer are counted, as the menu's note says them.
const ASSIGNED_MAX: i64 = 100;

#[derive(Serialize, ToSchema)]
pub struct ProjectAttention {
    /// The default branch's latest pipeline failed (false too when the viewer may not read CI).
    pub default_branch_failed: bool,
    /// A production environment whose last deployment failed, else one whose deployment waits
    /// (a manual or blocked job); for those who may read the code.
    pub production: Option<AttentionEnvironment>,
    /// Open critical and high findings on the default branch (Developers and above).
    pub findings: Option<AttentionFindings>,
    /// The active milestone due next, or when none is still to come the one most recently past due.
    pub next_milestone: Option<AttentionMilestone>,
    /// Open issues assigned to the viewer (at most 100; none signed out).
    pub assigned_issues: i64,
    /// Open merge requests waiting for the viewer's review (none signed out).
    pub review_requests: i64,
    /// Active schedules whose last pipeline failed, by their description (members who may push).
    pub failed_schedules: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct AttentionEnvironment {
    pub name: String,
    /// `failed` or `blocked`.
    pub status: String,
}

#[derive(Serialize, ToSchema)]
pub struct AttentionFindings {
    pub critical: i64,
    pub high: i64,
}

#[derive(Serialize, ToSchema)]
pub struct AttentionMilestone {
    pub title: String,
    pub due_date: NaiveDate,
}

/// The milestone due next: the nearest one still to come, or when all are past due the
/// latest of them (the one the team most likely still works on), not a long forgotten one.
fn next_due(dated: impl Iterator<Item = AttentionMilestone>, today: NaiveDate) -> Option<AttentionMilestone> {
    dated.min_by_key(|m| if m.due_date >= today { (0, m.due_date - today) } else { (1, today - m.due_date) })
}

/// What needs attention in a project now, for its menu: the default branch's pipeline when it
/// failed, production when it failed or waits, critical and high findings, the next milestone
/// due, your assigned issues and review requests, failing schedules. Each part only for whoever
/// may read its list.
#[utoipa::path(get, path = "/api/v1/projects/{id}/attention", responses((status = 200, body = ProjectAttention)), tag = "projects")]
pub async fn attention(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<ProjectAttention>> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    // the role worked out once; reads only, so nothing to audit
    let role = project_role(&state, &v, &p).await?;
    let code = allows(&v, &role, ProjectAction::ReadCode, &p);
    // the findings' rule (security.rs)
    let developer = code && (role.bypass || role.level >= forgust_db::access::DEVELOPER);
    // a signed-in person acting directly, as `/user/work` and the schedules' list ask
    let me = v.direct_user().map(|u| u.id);
    // the schedules' list needs Push; an administrator's bypass would be audited there, so
    // their notes are for the members who may push
    let pusher = me.is_some() && allows(&v, &role, ProjectAction::Push, &p) && !role.bypass;

    let mut default_branch_failed = false;
    if code && let Some(branch) = p.default_branch.as_deref() {
        // the pipelines' list for that ref, first page of one
        let latest = forgust_db::ci::list_pipelines(&state.db, p.id, Some(branch), None, None, 1, 0).await?;
        default_branch_failed = latest.first().is_some_and(|x| x.status == "failed");
    }

    let mut production = None;
    if code {
        let mut conn = state.db.acquire().await?;
        let envs = forgust_db::environments::list(&mut conn, p.id, Some("available")).await?;
        drop(conn);
        let prod = || envs.iter().filter(|e| e.environment.tier == "production");
        let with = |status: &str| prod().find(|e| e.last_deployment.as_ref().is_some_and(|d| d.status == status));
        production = with("failed").or_else(|| with("blocked")).map(|e| AttentionEnvironment {
            name: e.environment.name.clone(),
            status: e.last_deployment.as_ref().map(|d| d.status.clone()).unwrap_or_default(),
        });
    }

    let findings = if developer {
        let c = forgust_db::security::counts(&state.db, p.id).await?;
        Some(AttentionFindings { critical: c.critical, high: c.high })
    } else {
        None
    };

    let dated = forgust_db::milestones::list(&state.db, p.id, "active", "", v.search_viewer())
        .await?
        .into_iter()
        .filter_map(|m| m.due_date.map(|due_date| AttentionMilestone { title: m.title, due_date }));
    let next_milestone = next_due(dated, chrono::Utc::now().date_naive());

    let (mut assigned_issues, mut review_requests) = (0, 0);
    if let Some(uid) = me {
        let filter = forgust_db::issues::ListFilter {
            state: "opened",
            search: "",
            label: "",
            assignee_id: Some(uid),
            author_id: None,
            milestone_id: None,
            confidential: None,
            viewer: v.search_viewer(),
            limit: ASSIGNED_MAX,
            offset: 0,
        };
        assigned_issues = forgust_db::issues::list(&state.db, p.id, filter).await?.len() as i64;
        review_requests = forgust_db::people::pending_reviews(&state.db, uid, p.id).await?;
    }

    let mut failed_schedules = Vec::new();
    if pusher {
        for s in forgust_db::ci::schedules(&state.db, p.id).await? {
            let Some(last) = s.last_pipeline_id.filter(|_| s.active) else { continue };
            if forgust_db::ci::pipeline(&state.db, last).await?.is_some_and(|x| x.status == "failed") {
                failed_schedules.push(s.description);
            }
        }
    }

    Ok(Json(ProjectAttention {
        default_branch_failed,
        production,
        findings,
        next_milestone,
        assigned_issues,
        review_requests,
        failed_schedules,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(title: &str, due: &str) -> AttentionMilestone {
        AttentionMilestone { title: title.into(), due_date: due.parse().unwrap() }
    }

    #[test]
    fn next_due_prefers_the_nearest_to_come_then_the_latest_late() {
        let today: NaiveDate = "2026-06-10".parse().unwrap();
        let title = |v: Vec<AttentionMilestone>| next_due(v.into_iter(), today).map(|m| m.title);
        assert_eq!(title(vec![m("old", "2025-01-10"), m("next", "2026-06-17"), m("later", "2026-09-01")]).as_deref(), Some("next"));
        assert_eq!(title(vec![m("today", "2026-06-10"), m("next", "2026-06-17")]).as_deref(), Some("today"));
        assert_eq!(title(vec![m("old", "2025-01-10"), m("recent", "2026-06-01")]).as_deref(), Some("recent"));
        assert_eq!(title(vec![]), None);
    }
}
