//! Environments and deployments: what was deployed where, stopping an
//! environment, and who may deploy (protected environments).

use axum::Json;
use axum::extract::{Path, Query, State};
use forgust_db::environments::{self as edb, Deployment, Environment, EnvironmentSummary, ProtectedEnvironment};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::project_for;
use crate::auth::authz::ProjectAction;
use crate::auth::{Principal, SignedIn, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::services;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct ListQuery {
    /// available (default), stopped, or all.
    state: Option<String>,
}

/// Who may stop which of a project's environments: push access and, for a
/// protected one, the level its rule asks (stopping it is deploying to it).
/// It only answers: what stops one audits it.
async fn stop_rule(state: &AppState, v: &Principal, p: &forgust_db::projects::Project) -> ApiResult<impl Fn(&str) -> bool + use<>> {
    let push = crate::auth::authz::asking(crate::auth::authz::can_project(state, v, ProjectAction::Push, p)).await?;
    let rules = edb::protected(&state.db, p.id).await?;
    let level = match v.user() {
        _ if v.is_admin() => forgust_db::access::OWNER,
        Some(u) => forgust_db::authz::project_level(&state.db, u.id, p.id).await?.unwrap_or(0),
        None => 0,
    };
    Ok(move |name: &str| push && crate::ci::environments::may_deploy_to(&rules, name, level))
}

#[derive(Serialize, ToSchema)]
pub struct EnvironmentRow {
    #[serde(flatten)]
    pub summary: EnvironmentSummary,
    /// Whether you may stop it (a protected one asks for more than push access).
    pub can_stop: bool,
}

/// Environments of the project, their last deployment and whether you may stop each (`state`: available, stopped, all).
#[utoipa::path(get, path = "/api/v1/projects/{id}/environments", responses((status = 200, body = [EnvironmentRow])), tag = "ci")]
pub async fn list(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<EnvironmentRow>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let filter = match q.state.as_deref() {
        None | Some("available") => Some("available"),
        Some("stopped") => Some("stopped"),
        Some("all") => None,
        Some(_) => return Err(ApiError::bad("state is available, stopped or all")),
    };
    let mut conn = state.db.acquire().await?;
    let list = edb::list(&mut conn, p.id, filter).await?;
    drop(conn);
    let may_stop = stop_rule(&state, &v, &p).await?;
    Ok(Json(list.into_iter().map(|summary| EnvironmentRow { can_stop: may_stop(&summary.environment.name), summary }).collect()))
}

/// A deployment, with the pipeline and the merge request it came from.
#[derive(Serialize, ToSchema)]
pub struct DeploymentRow {
    #[serde(flatten)]
    pub deployment: Deployment,
    /// The pipeline of its job.
    pub pipeline_iid: Option<i64>,
    /// That pipeline's merge request, or the one whose merge made its commit.
    pub merge_request: Option<forgust_db::merge_requests::MrRef>,
    /// How long its job ran, in seconds, the wait to start it apart (once it finished).
    pub job_duration: Option<f64>,
}

#[derive(Serialize, ToSchema)]
pub struct EnvironmentDetail {
    #[serde(flatten)]
    pub environment: Environment,
    pub deployments: Vec<DeploymentRow>,
    pub protected: bool,
    /// Protected: the role it asks for at least to deploy to it or stop it (developer, maintainer or owner).
    pub deploy_role: Option<String>,
    pub can_stop: bool,
}

/// One environment: its last 100 deployments, whether it is protected and whether you may stop it.
#[utoipa::path(get, path = "/api/v1/projects/{id}/environments/{env_id}", responses((status = 200, body = EnvironmentDetail)), tag = "ci")]
pub async fn show(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, env_id)): Path<(String, i64)>,
) -> ApiResult<Json<EnvironmentDetail>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let e = edb::find(&state.db, p.id, env_id).await?.ok_or(ApiError::NotFound)?;
    let deployments = edb::deployments(&state.db, e.id, 100).await?;
    let ids: Vec<i64> = deployments.iter().map(|d| d.id).collect();
    let mut origins: std::collections::HashMap<i64, edb::DeploymentOrigin> =
        edb::origins(&state.db, &ids).await?.into_iter().map(|o| (o.deployment_id, o)).collect();
    let deployments = deployments
        .into_iter()
        .map(|d| {
            let o = origins.remove(&d.id);
            DeploymentRow {
                pipeline_iid: o.as_ref().and_then(|o| o.pipeline_iid),
                job_duration: o.as_ref().and_then(|o| o.job_duration),
                merge_request: o.and_then(|o| o.merge_request),
                deployment: d,
            }
        })
        .collect();
    // the strictest rule that matches it is the one that holds
    let level = edb::protected(&state.db, p.id).await?.iter().filter(|r| r.matches(&e.name)).map(|r| r.deploy_access_level).max();
    let can_stop = stop_rule(&state, &v, &p).await?(&e.name);
    Ok(Json(EnvironmentDetail {
        environment: e,
        deployments,
        protected: level.is_some(),
        deploy_role: level.map(|l| forgust_db::access::name(l).to_owned()),
        can_stop,
    }))
}

/// Stop an environment: its `on_stop` job runs (as you), or it is marked stopped.
#[utoipa::path(post, path = "/api/v1/projects/{id}/environments/{env_id}/stop", responses((status = 200, body = Environment)), tag = "ci")]
pub async fn stop(
    State(state): State<AppState>,
    SignedIn(me, principal): SignedIn,
    Path((id, env_id)): Path<(String, i64)>,
) -> ApiResult<Json<Environment>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Push).await?;
    let e = edb::find(&state.db, p.id, env_id).await?.ok_or(ApiError::NotFound)?;
    if !stop_rule(&state, &principal, &p).await?(&e.name) {
        return Err(ApiError::forbidden("this environment is protected: you may not stop it"));
    }
    crate::ci::environments::stop(&state, p.id, e.id, Some(me.id)).await?;
    let after = edb::find(&state.db, p.id, env_id).await?.ok_or(ApiError::NotFound)?;
    // with an `on_stop` job, that job deploys (and says so)
    if e.state != "stopped" && after.state == "stopped" {
        let rules = edb::protected(&state.db, p.id).await?;
        let enough = |own: i16| crate::ci::environments::may_deploy_to(&rules, &e.name, own);
        crate::auth::authz::past_rule(&state, &principal, p.id, "Deploy", enough).await;
    }
    services::audit(&state, &principal, "environment_stopped", Some(("project", p.id)), json!({ "environment": e.name }), None).await;
    Ok(Json(after))
}

/// Delete a stopped environment and its deployment history.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/environments/{env_id}", responses((status = 200)), tag = "ci")]
pub async fn delete(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, env_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let e = edb::find(&state.db, p.id, env_id).await?.ok_or(ApiError::NotFound)?;
    if !edb::delete(&state.db, p.id, env_id).await? {
        return Err(ApiError::conflict("only a stopped environment can be deleted"));
    }
    services::audit(&state, &principal, "environment_deleted", Some(("project", p.id)), json!({ "environment": e.name }), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// Protected environments of the project: names or globs and the access level deploying to them needs.
#[utoipa::path(get, path = "/api/v1/projects/{id}/protected_environments", responses((status = 200, body = [ProtectedEnvironment])), tag = "ci")]
pub async fn protected(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<ProtectedEnvironment>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    Ok(Json(edb::protected(&state.db, p.id).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct ProtectEnvironment {
    /// A name or a glob (`review/*`).
    pub name: String,
    /// developer, maintainer (default) or owner.
    #[serde(default)]
    pub deploy_access_level: Option<String>,
}

/// Protect an environment name or glob, or change the level it asks for deploying (Maintainers only).
#[utoipa::path(post, path = "/api/v1/projects/{id}/protected_environments", request_body = ProtectEnvironment, responses((status = 200, body = [ProtectedEnvironment])), tag = "ci")]
pub async fn protect(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<ProtectEnvironment>,
) -> ApiResult<Json<Vec<ProtectedEnvironment>>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let name = req.name.trim();
    if name.is_empty() || name.len() > 255 || globset::Glob::new(name).is_err() {
        return Err(ApiError::bad("invalid environment name or pattern"));
    }
    let level = match req.deploy_access_level.as_deref().unwrap_or("maintainer") {
        "developer" => forgust_db::access::DEVELOPER,
        "maintainer" => forgust_db::access::MAINTAINER,
        "owner" => forgust_db::access::OWNER,
        _ => return Err(ApiError::bad("deploy_access_level is developer, maintainer or owner")),
    };
    let previous = edb::protected(&state.db, p.id).await?.into_iter().find(|e| e.name == name).map(|e| e.deploy_access_level);
    edb::protect(&state.db, p.id, name, level).await?;
    let details = json!({ "name": name, "level": level, "previous_level": previous });
    services::audit(&state, &principal, "environment_protected", Some(("project", p.id)), details, None).await;
    Ok(Json(edb::protected(&state.db, p.id).await?))
}

/// Remove an environment's protection (project admins).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/protected_environments/{pe_id}", responses((status = 200)), tag = "ci")]
pub async fn unprotect(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, pe_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let previous = edb::protected(&state.db, p.id).await?.into_iter().find(|e| e.id == pe_id);
    if !edb::unprotect(&state.db, p.id, pe_id).await? {
        return Err(ApiError::NotFound);
    }
    let details = json!({
        "id": pe_id,
        "name": previous.as_ref().map(|e| &e.name),
        "previous_level": previous.as_ref().map(|e| e.deploy_access_level),
    });
    services::audit(&state, &principal, "environment_unprotected", Some(("project", p.id)), details, None).await;
    Ok(Json(json!({ "ok": true })))
}
