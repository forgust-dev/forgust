//! What needs attention in a project now, in one answer: the notes its menu shows under a
//! section (a failure, what waits, a risk, a close date, work given to you), and the branches you
//! just pushed. Each part comes only to whoever may read the list it is taken from, by the same
//! rule as that list.

use axum::Json;
use axum::extract::{Path, State};
use chrono::{Duration, NaiveDate, Utc};
use forgust_db::contributions::PushedBranch;
use serde::Serialize;
use utoipa::ToSchema;

use super::environments::{Deployed, Names};
use super::project_for;
use crate::auth::Viewer;
use crate::auth::authz::{ProjectAction, allows, project_role};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Serialize, ToSchema)]
pub struct ProjectAttention {
    /// The default branch's latest pipeline failed (false too when the viewer may not read CI).
    pub default_branch_failed: bool,
    /// A production environment whose last deployment failed, else one whose deployment waits
    /// (a manual or blocked job); for those who may read the code.
    pub production: Option<AttentionEnvironment>,
    /// Open critical and high findings on the default branch (Developers and above).
    pub findings: Option<AttentionFindings>,
    /// The active milestones with a due date, the soonest first: the reader picks the one due
    /// first in their own days (the web app's `nextDue`), so its note and the date agree; one with
    /// nothing left in it can be closed rather than be late.
    pub milestones: Vec<AttentionMilestone>,
    /// Open issues assigned to the viewer (none signed out).
    pub assigned_issues: i64,
    /// Open merge requests waiting for the viewer's review (none signed out).
    pub review_requests: i64,
    /// Active schedules whose last run failed, by their description (members who may push).
    pub failed_schedules: Vec<String>,
    /// The branches the viewer pushed in the last hours that no merge request follows and that
    /// bring something to the default branch, the latest first, two at most (those who may push).
    pub pushed_branches: Vec<PushedBranch>,
    /// The viewer put away the reminder of what is not released yet (`release_reminder`).
    pub release_reminder_hidden: bool,
}

/// How long a pushed branch waits for its merge request to be offered.
const PUSHED_HOURS: i64 = 4;
/// How many of them are told.
const PUSHED_SHOWN: usize = 2;

#[derive(Serialize, ToSchema)]
pub struct AttentionEnvironment {
    pub name: String,
    /// `failed` or `blocked`.
    pub status: String,
    /// Its last deployment, the one to run again or to start (the Overview's For you).
    pub deployment: Deployed,
    /// What runs there meanwhile, which it would take the place of; none when nothing went through yet.
    pub live: Option<Deployed>,
    /// Whether you may deploy there (a protected one asks for more than push access).
    pub can_deploy: bool,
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
    /// Its issues and merge requests still open (of those the viewer may see).
    pub left: i64,
    /// Its issues closed and merge requests merged.
    pub done: i64,
}

/// What needs attention in a project now, for its menu and its Overview's For you: the default
/// branch's pipeline when it failed, production when it failed or waits, critical and high
/// findings, the dated milestones, your assigned issues and review requests, failing schedules,
/// the branches you just pushed. Each part only for whoever may read its list.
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
    let may_push = allows(&v, &role, ProjectAction::Push, &p);
    let pusher = me.is_some() && may_push && !role.bypass;

    // each part on its own: asked together, the answer waits for the slowest, not their sum
    let default_branch_failed = async {
        if !code {
            return Ok(false);
        }
        // as beside the project in a list, and as the Smart View says where it is broken: a job
        // that failed at its last run counts, though a newer pipeline passed without it
        super::broken::default_branch_fails(&state, &p).await
    };
    let production = async {
        if !code {
            return Ok(None);
        }
        let mut conn = state.db.acquire().await?;
        let envs = forgust_db::environments::list(&mut conn, p.id, Some("available")).await?;
        drop(conn);
        let prod = || envs.iter().filter(|e| e.environment.tier == "production");
        let with = |status: &str| prod().find(|e| e.last_deployment.as_ref().is_some_and(|d| d.status == status));
        let Some((e, d)) = with("failed").or_else(|| with("blocked")).and_then(|e| Some((e, e.last_deployment.clone()?))) else {
            return Ok::<_, ApiError>(None);
        };
        let can_deploy = super::environments::deploy_rule(&state, &v, &p).await?(&e.environment.name);
        let names = Names::of(&state, &p, e.live.iter().chain([&d]).map(|d| d.sha.as_str()).collect()).await;
        Ok(Some(AttentionEnvironment {
            name: e.environment.name.clone(),
            status: d.status.clone(),
            live: e.live.clone().map(|d| names.deployed(d)),
            deployment: names.deployed(d),
            can_deploy,
        }))
    };
    let findings = async {
        if !developer {
            return Ok(None);
        }
        let c = forgust_db::security::counts(&state.db, p.id).await?;
        Ok::<_, ApiError>(Some(AttentionFindings { critical: c.critical, high: c.high }))
    };
    // listed soonest due first
    let milestones = async {
        let list = forgust_db::milestones::list(&state.db, p.id, "active", "", v.search_viewer()).await?;
        Ok::<_, ApiError>(
            list.into_iter()
                .filter_map(|m| {
                    m.due_date.map(|due_date| AttentionMilestone {
                        left: m.open_issues + m.open_merge_requests,
                        done: m.closed_issues + m.merged_merge_requests,
                        title: m.title,
                        due_date,
                    })
                })
                .collect(),
        )
    };
    let assigned_issues = async {
        let Some(uid) = me else { return Ok(0) };
        Ok::<_, ApiError>(forgust_db::issues::assigned_open_count(&state.db, p.id, uid, v.search_viewer()).await?)
    };
    let review_requests = async {
        let Some(uid) = me else { return Ok(0) };
        Ok::<_, ApiError>(forgust_db::people::pending_reviews(&state.db, uid, p.id).await?)
    };
    let failed_schedules = async {
        if !pusher {
            return Ok(Vec::new());
        }
        Ok::<_, ApiError>(forgust_db::ci::failed_schedules(&state.db, p.id).await?)
    };
    // their own pushes: nothing an administrator's bypass would have to say
    let pushed_branches = async {
        let mut told = Vec::new();
        let (Some(uid), Some(default)) = (me.filter(|_| may_push), p.default_branch.as_deref()) else { return Ok(told) };
        let since = Utc::now() - Duration::hours(PUSHED_HOURS);
        for b in forgust_db::contributions::pushed_branches(&state.db, uid, p.id, default, since).await? {
            // gone since, or all of it in the default branch already: nothing to ask for (a
            // repository that cannot be read tells none, rather than hide the other parts)
            let Ok(Some(head)) = state.storage.resolve(p.id, &format!("refs/heads/{}", b.name)).await else { continue };
            if state.storage.is_ancestor(p.id, &head, &format!("refs/heads/{default}")).await.unwrap_or(true) {
                continue;
            }
            told.push(b);
            if told.len() == PUSHED_SHOWN {
                break;
            }
        }
        Ok::<_, ApiError>(told)
    };
    let release_reminder_hidden = async {
        let Some(uid) = me.filter(|_| may_push) else { return Ok(false) };
        Ok::<_, ApiError>(forgust_db::releases::reminder_hidden(&state.db, uid, p.id).await?)
    };
    let (
        default_branch_failed,
        production,
        findings,
        milestones,
        assigned_issues,
        review_requests,
        failed_schedules,
        pushed_branches,
        release_reminder_hidden,
    ) = tokio::try_join!(
        default_branch_failed,
        production,
        findings,
        milestones,
        assigned_issues,
        review_requests,
        failed_schedules,
        pushed_branches,
        release_reminder_hidden
    )?;

    Ok(Json(ProjectAttention {
        default_branch_failed,
        production,
        findings,
        milestones,
        assigned_issues,
        review_requests,
        failed_schedules,
        pushed_branches,
        release_reminder_hidden,
    }))
}
