//! What is here of GitHub's REST API: a job's actions have this server as
//! `GITHUB_API_URL`. One call is answered, a repository's description
//! (`docker/metadata-action` starts with it); the others say that this isn't
//! GitHub's API, instead of a 404 which actions read as "no such pull
//! request". Not part of our own API, so not in its OpenAPI document.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use forgust_db::projects::Project;
use forgust_db::visibility;
use serde_json::json;

use crate::auth::authz::{ProjectAction, require_project};
use crate::auth::{Principal, principal_from_token};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    // a change to a repository isn't here either
    let repo = || get(repository).fallback(|| async { not_here() });
    Router::new().route("/api/v1/repos/{owner}/{repo}", repo()).route("/api/v3/repos/{owner}/{repo}", repo())
}

/// Whether `path`, which no route knows, is one of GitHub's API: under
/// `GITHUB_API_URL` (`/api/v1`) and `GITHUB_GRAPHQL_URL`, or `/api/v3`, where
/// some actions look for it on any server but github.com.
pub fn is_call(path: &str) -> bool {
    if path.starts_with("/api/v3/") {
        return true;
    }
    let first = path.strip_prefix("/api/v1/").and_then(|p| p.split('/').next());
    matches!(first, Some("repos" | "orgs" | "rate_limit" | "gists" | "app" | "installation" | "graphql"))
}

/// The answer to any other call; GitHub's clients show its message.
pub fn not_here() -> Response {
    let message = "Forgust doesn't have GitHub's API: an action or a script that calls it doesn't work here";
    (StatusCode::NOT_IMPLEMENTED, Json(json!({ "message": message }))).into_response()
}

/// GitHub's `GET /repos/{owner}/{repo}`, with the fields Forgust has.
async fn repository(State(state): State<AppState>, Path((owner, repo)): Path<(String, String)>, headers: HeaderMap) -> Response {
    match find(&state, &format!("{owner}/{repo}"), &headers).await {
        Ok(p) => Json(shown(&state, &p)).into_response(),
        Err(ApiError::NotFound) => {
            let message = format!(
                "Not found: no project `{owner}/{repo}` that anyone may see. For a private project, or one in a subgroup, \
                 give the action the job's token: `with: {{ github-token: \"${{{{ github.token }}}}\" }}` (or its input for it)"
            );
            (StatusCode::NOT_FOUND, Json(json!({ "message": message }))).into_response()
        }
        Err(e) => e.into_response(),
    }
}

async fn find(state: &AppState, path: &str, headers: &HeaderMap) -> ApiResult<Project> {
    let principal = principal(state, headers).await?;
    // GitHub's clients know two levels: `group/sub/app` comes as `group/sub`,
    // which the job's token tells is its own project
    if let Principal::Job { project_id, .. } = &principal
        && let Some(own) = forgust_db::projects::find(&state.db, *project_id).await?
        && own.full_path.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'))
    {
        require_project(state, &principal, ProjectAction::Read, &own).await?;
        return Ok(own);
    }
    crate::api::project_for(state, &principal, path, ProjectAction::Read).await
}

/// Who calls, by the token alone: GitHub's clients send `token …` or `bearer …`.
async fn principal(state: &AppState, headers: &HeaderMap) -> ApiResult<Principal> {
    let Some(raw) = headers.get(header::AUTHORIZATION) else { return Ok(Principal::Anonymous) };
    let raw = raw.to_str().map_err(|_| ApiError::Unauthorized)?;
    let token = ["token", "bearer"].iter().find_map(|s| crate::git_http::credentials(raw, s)).ok_or(ApiError::Unauthorized)?;
    let p = principal_from_token(state, token.trim()).await?.ok_or(ApiError::Unauthorized)?;
    // as our own API's reads, and the job's token besides
    if matches!(p, Principal::Job { .. }) || matches!(p, Principal::User { .. }) && p.has_scope("read_api") {
        Ok(p)
    } else {
        Err(ApiError::forbidden("token scope does not allow this request"))
    }
}

fn shown(state: &AppState, p: &Project) -> serde_json::Value {
    let url = format!("{}/{}", state.cfg.server.external_url.trim_end_matches('/'), p.full_path);
    json!({
        "id": p.id,
        "name": p.path,
        "full_name": p.full_path,
        "owner": { "login": p.full_path.rsplit_once('/').map_or("", |(o, _)| o) },
        "description": (!p.description.is_empty()).then_some(&p.description),
        "private": p.visibility != visibility::PUBLIC,
        "visibility": visibility::name(p.visibility),
        "html_url": url,
        "clone_url": format!("{url}.git"),
        "default_branch": p.default_branch,
        "archived": p.archived(),
        "created_at": p.created_at,
        // not known here
        "license": null,
    })
}
