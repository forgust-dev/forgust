//! The admin area's list of the actions and functions pipelines use, and by
//! which projects. Read-only: where they may come from is in the configuration
//! file (`ci.actions_default`, `ci.action_sources`).

use axum::Json;
use axum::extract::{Query, State};
use chrono::{DateTime, Utc};
use forgust_db::ci_actions::UsedBy;
use serde::Serialize;
use utoipa::ToSchema;

use super::Paging;
use crate::auth::Admin;
use crate::error::ApiResult;
use crate::state::AppState;

/// Most projects listed under one action (all are counted).
const MAX_PROJECTS: i64 = 100;

#[derive(Serialize, ToSchema)]
pub struct ActionsInUse {
    /// Where `owner/repo@ref` comes from (`ci.actions_default`): a forge's URL,
    /// `self:<group>`, or empty when actions are named by their full URL only.
    pub default_source: String,
    /// The only places actions may come from (`ci.action_sources`); empty: any.
    pub allowed_sources: Vec<String>,
    /// How many days an action no pipeline uses any more stays listed.
    pub kept_days: i32,
    /// A page of them, those in the most projects first.
    pub actions: Vec<ActionInUse>,
}

#[derive(Serialize, ToSchema)]
pub struct ActionInUse {
    /// As workflows name it (`actions/setup-node@v7`).
    pub reference: String,
    /// `action` (`action.yml` from a git repository), `image` (a `docker://`
    /// action) or `function` (`func.yml`, from a registry).
    pub kind: String,
    /// An action's repository.
    pub url: Option<String>,
    /// Whether `ci.action_sources` allows it now: a new pipeline that uses one it doesn't is refused.
    pub allowed: bool,
    /// How many projects use it.
    pub projects: i64,
    pub last_used_at: DateTime<Utc>,
    /// Those that used it last, at most 100.
    pub used_by: Vec<UsedBy>,
}

/// The actions and functions pipelines used lately, and the projects that use them.
///
/// `search` looks in the reference, the repository, the commit or digest, and
/// the projects' paths. Those Forgust runs itself (`actions/checkout`,
/// `actions/cache`…) and a repository's own (`./path`) are not listed.
#[utoipa::path(get, path = "/api/v1/admin/actions", params(
    ("page" = Option<i64>, Query), ("per_page" = Option<i64>, Query), ("search" = Option<String>, Query),
), responses((status = 200, body = ActionsInUse)), tag = "admin")]
pub async fn in_use(State(state): State<AppState>, Admin(..): Admin, Query(q): Query<Paging>) -> ApiResult<Json<ActionsInUse>> {
    let found = forgust_db::ci_actions::in_use(&state.db, q.search.trim(), MAX_PROJECTS, q.limit(), q.offset()).await?;
    let actions = found
        .into_iter()
        .map(|a| ActionInUse {
            allowed: crate::ci::actions::allowed_now(&state, &a.reference, a.url.as_deref()),
            reference: a.reference,
            kind: a.kind,
            url: a.url,
            projects: a.projects,
            last_used_at: a.last_used_at,
            used_by: a.used_by.0,
        })
        .collect();
    Ok(Json(ActionsInUse {
        default_source: state.cfg.ci.actions_default.trim().into(),
        allowed_sources: state.cfg.ci.action_sources.clone(),
        kept_days: forgust_db::ci_actions::USES_KEPT_DAYS,
        actions,
    }))
}
