//! What is here of GitHub's REST API: a job's actions have this server as
//! `GITHUB_API_URL`. One call is answered, a repository's description
//! (`docker/metadata-action` starts with it); the others say that this isn't
//! GitHub's API, instead of a 404 which actions read as "no such pull
//! request". Not part of our own API, so not in its OpenAPI document.

use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use forgust_db::projects::Project;
use forgust_db::visibility;
use serde_json::json;

use crate::auth::authz::{ProjectAction, require_project};
use crate::auth::{Principal, credentials, principal_from_token};
use crate::config::Config;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    // a change to a repository isn't here either
    let repo = || get(repository).fallback(|| async { not_here() });
    Router::new().route("/api/v1/repos/{owner}/{repo}", repo()).route("/api/v3/repos/{owner}/{repo}", repo())
}

/// Whether `path`, which no route knows, is one of GitHub's API: under
/// `GITHUB_API_URL` (`/api/v1`) and `GITHUB_GRAPHQL_URL`, or `/api/v3`, where
/// some actions look for it on any server but github.com. GitHub's own clients
/// say what they are, at `/api/graphql` too, which is GitLab's address as well.
pub fn is_call(path: &str, headers: &HeaderMap) -> bool {
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let github = accept.contains("application/vnd.github");
    let Some(rest) = path.strip_prefix("/api/v1/") else {
        return path.starts_with("/api/v3/") || github && path == "/api/graphql";
    };
    let first = rest.split('/').next().unwrap_or_default();
    github || matches!(first, "repos" | "orgs" | "rate_limit" | "gists" | "app" | "installation" | "graphql")
}

/// The answer to any other call; GitHub's clients show its message.
pub fn not_here() -> Response {
    let message = "Forgust doesn't have GitHub's API: an action or a script that calls it doesn't work here";
    (StatusCode::NOT_IMPLEMENTED, Json(json!({ "message": message }))).into_response()
}

/// GitHub's `GET /repos/{owner}/{repo}`, with the fields Forgust has.
async fn repository(State(state): State<AppState>, Path((owner, repo)): Path<(String, String)>, req: Request) -> Response {
    // git sends the token there: over TLS if this was
    let clone_from = crate::runner_tls::url_for(&state.cfg, &req);
    let headers = req.into_parts().0.headers;
    match find(&state, &format!("{owner}/{repo}"), &headers).await {
        Ok(p) => Json(shown(&state, &p, &clone_from)).into_response(),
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
    // the job's own project, by its path or cut short: GitHub's clients know two
    // levels, and `group/sub/app` comes as `group/sub`
    if let Principal::Job { project_id, .. } = &principal
        && let Some(own) = forgust_db::projects::find(&state.db, *project_id).await?
        && own.full_path.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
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
    let token = ["token", "bearer"].iter().find_map(|s| credentials(raw, s)).ok_or(ApiError::Unauthorized)?;
    let p = principal_from_token(state, token.trim()).await?.ok_or(ApiError::Unauthorized)?;
    // as our own API's reads, and the job's token besides
    if matches!(p, Principal::Job { .. }) || matches!(p, Principal::User { .. }) && p.has_scope("read_api") {
        Ok(p)
    } else {
        Err(ApiError::forbidden("token scope does not allow this request"))
    }
}

/// A project as GitHub describes a repository, in its events and its API alike.
pub(crate) fn repository_json(cfg: &Config, p: &Project) -> serde_json::Value {
    json!({
        "full_name": p.full_path,
        "name": p.path,
        "owner": { "login": p.full_path.rsplit_once('/').map_or("", |(o, _)| o) },
        "html_url": cfg.web_url(&p.full_path),
        "default_branch": p.default_branch.as_deref().unwrap_or_default(),
    })
}

/// What its API says besides.
fn shown(state: &AppState, p: &Project, clone_from: &str) -> serde_json::Value {
    let mut repo = repository_json(&state.cfg, p);
    repo["id"] = p.id.into();
    repo["description"] = (!p.description.is_empty()).then_some(p.description.as_str()).into();
    repo["private"] = (p.visibility != visibility::PUBLIC).into();
    repo["visibility"] = visibility::name(p.visibility).into();
    repo["clone_url"] = format!("{clone_from}/{}.git", p.full_path).into();
    repo["archived"] = p.archived().into();
    repo["created_at"] = json!(p.created_at);
    // not known here
    repo["license"] = serde_json::Value::Null;
    repo
}
