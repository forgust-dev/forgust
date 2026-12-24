//! The container registry for people (ADR-0022): a project's images, their
//! tags, deleting them, and the cleanup policy. Clients use `/v2/` instead.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderValue;
use axum::response::{IntoResponse, Response};
use forgust_db::registry::{self as rdb, CleanupPolicy, ImageTag, RepositorySummary};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};

use super::project_for;
use crate::auth::authz::ProjectAction;
use crate::auth::{SignedIn, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::services;
use crate::services::images::ImageTagDetail;
use crate::state::AppState;

#[derive(Serialize, ToSchema)]
pub struct ImageRepository {
    #[serde(flatten)]
    pub repository: RepositorySummary,
    /// What to pull: `host/group/project[/name]`.
    pub location: String,
}

#[derive(Serialize, ToSchema)]
pub struct RegistryInfo {
    pub enabled: bool,
    /// `CI_REGISTRY`: what `docker login` takes.
    pub host: String,
    /// `CI_REGISTRY_IMAGE`.
    pub image: String,
    pub repositories: Vec<ImageRepository>,
}

impl ImageRepository {
    fn of(state: &AppState, full_path: &str, repository: RepositorySummary) -> Self {
        let location = crate::registry::location(state, full_path, &repository.name);
        ImageRepository { repository, location }
    }
}

/// Container registry of the project: whether it is on, the host and image to push to, its image repositories.
#[utoipa::path(get, path = "/api/v1/projects/{id}/registry", responses((status = 200, body = RegistryInfo)), tag = "registry")]
pub async fn info(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<RegistryInfo>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let image = crate::registry::image_of(&state, &p.full_path);
    let repositories = services::images::repositories(&state, p.id, None).await?;
    let repositories = repositories.into_iter().map(|r| ImageRepository::of(&state, &p.full_path, r)).collect();
    Ok(Json(RegistryInfo { enabled: state.cfg.registry.enabled, host: crate::registry::host(&state), image, repositories }))
}

pub(crate) async fn repo_of(state: &AppState, project_id: i64, repo_id: i64) -> ApiResult<rdb::Repository> {
    rdb::repository_by_id(&state.db, repo_id).await?.filter(|r| r.project_id == project_id).ok_or(ApiError::NotFound)
}

/// One of the project's image repositories: its size, how many tags it has and the newest.
#[utoipa::path(get, path = "/api/v1/projects/{id}/registry/repositories/{repository_id}", responses((status = 200, body = ImageRepository)), tag = "registry")]
pub async fn repository(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, repo_id)): Path<(String, i64)>,
) -> ApiResult<Json<ImageRepository>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let found = services::images::repositories(&state, p.id, Some(repo_id)).await?.pop().ok_or(ApiError::NotFound)?;
    Ok(Json(ImageRepository::of(&state, &p.full_path, found)))
}

#[derive(Deserialize, IntoParams)]
pub struct TagsQuery {
    /// Part of a tag's name.
    #[serde(default)]
    search: String,
    /// Page, from 1.
    #[serde(default = "super::default_page")]
    page: i64,
    /// At most 100; 50 by default.
    #[serde(default = "tags_per_page")]
    per_page: i64,
}
fn tags_per_page() -> i64 {
    50
}

/// Tags of one of the project's image repositories, the last pushed first, a page at a time: what each runs on, who pushed it and from which job; `x-total` counts those that match.
#[utoipa::path(get, path = "/api/v1/projects/{id}/registry/repositories/{repository_id}/tags", params(TagsQuery), responses((status = 200, body = [ImageTag], headers(("x-total" = usize, description = "Tags matching the search")))), tag = "registry")]
pub async fn tags(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, repo_id)): Path<(String, i64)>,
    Query(q): Query<TagsQuery>,
) -> ApiResult<Response> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let repo = repo_of(&state, p.id, repo_id).await?;
    let (limit, offset) = super::page_window(q.page, q.per_page);
    let search = q.search.trim();
    let (mut tags, total) =
        tokio::try_join!(rdb::image_tags(&state.db, repo.id, search, None, limit, offset), rdb::count_tags(&state.db, repo.id, search))?;
    services::images::fill_platforms(&state, repo.id, &mut tags).await?;
    let mut r = Json(tags).into_response();
    r.headers_mut().insert("x-total", HeaderValue::from(total));
    Ok(r)
}

/// One tag of an image repository: its images by platform, what they start, their layers and the step that made each.
#[utoipa::path(get, path = "/api/v1/projects/{id}/registry/repositories/{repository_id}/tags/{tag}", responses((status = 200, body = ImageTagDetail)), tag = "registry")]
pub async fn tag(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, repo_id, name)): Path<(String, i64, String)>,
) -> ApiResult<Json<ImageTagDetail>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let repo = repo_of(&state, p.id, repo_id).await?;
    let mut tag = rdb::image_tag(&state.db, repo.id, &name).await?.ok_or(ApiError::NotFound)?;
    services::images::fill_platforms(&state, repo.id, std::slice::from_mut(&mut tag)).await?;
    let location = format!("{}:{name}", crate::registry::location(&state, &p.full_path, &repo.name));
    // deleted between the two reads: not found either
    let found = services::images::describe(&state, repo.id, tag, location).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(found))
}

/// Delete one tag of an image repository (anyone who may push).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/registry/repositories/{repository_id}/tags/{tag}", responses((status = 200)), tag = "registry")]
pub async fn delete_tag(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, repo_id, tag)): Path<(String, i64, String)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Push).await?;
    let repo = repo_of(&state, p.id, repo_id).await?;
    if !rdb::delete_tag(&state.db, repo.id, &tag).await? {
        return Err(ApiError::NotFound);
    }
    services::audit(
        &state,
        &principal,
        "registry_tag_deleted",
        Some(("project", p.id)),
        json!({ "repository": repo.name, "tag": tag }),
        None,
    )
    .await;
    crate::registry::changed(&state, p.id);
    Ok(Json(json!({ "ok": true })))
}

/// Delete an image repository with all its tags (its layers go with the next sweep).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/registry/repositories/{repository_id}", responses((status = 200)), tag = "registry")]
pub async fn delete_repository(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, repo_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let repo = repo_of(&state, p.id, repo_id).await?;
    rdb::delete_repository(&state.db, repo.id).await?;
    services::audit(&state, &principal, "registry_repository_deleted", Some(("project", p.id)), json!({ "repository": repo.name }), None)
        .await;
    crate::registry::changed(&state, p.id);
    Ok(Json(json!({ "ok": true })))
}

/// Cleanup policy of the project's container images: which tags it removes or keeps, and after how long.
#[utoipa::path(get, path = "/api/v1/projects/{id}/registry/cleanup_policy", responses((status = 200, body = CleanupPolicy)), tag = "registry")]
pub async fn cleanup_policy(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<CleanupPolicy>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    Ok(Json(rdb::cleanup_policy(&state.db, p.id).await?))
}

fn check_policy(policy: &CleanupPolicy) -> ApiResult<()> {
    for (what, re) in [("tags to remove", &policy.name_regex), ("tags to keep", &policy.name_regex_keep)] {
        if !re.is_empty() {
            crate::registry::tag_pattern(re).map_err(|e| ApiError::bad(format!("the pattern of {what} is not valid: {e}")))?;
        }
    }
    if policy.keep_n.is_some_and(|n| n < 0) || policy.older_than_days.is_some_and(|d| d < 0) {
        return Err(ApiError::bad("counts cannot be negative"));
    }
    Ok(())
}

/// Replace the cleanup policy of the project's container images (Maintainers only).
#[utoipa::path(put, path = "/api/v1/projects/{id}/registry/cleanup_policy", request_body = CleanupPolicy, responses((status = 200, body = CleanupPolicy)), tag = "registry")]
pub async fn set_cleanup_policy(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
    Json(policy): Json<CleanupPolicy>,
) -> ApiResult<Json<CleanupPolicy>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    check_policy(&policy)?;
    rdb::set_cleanup_policy(&state.db, p.id, &policy).await?;
    services::audit(
        &state,
        &principal,
        "registry_cleanup_policy_changed",
        Some(("project", p.id)),
        serde_json::to_value(&policy).unwrap_or_default(),
        None,
    )
    .await;
    Ok(Json(rdb::cleanup_policy(&state.db, p.id).await?))
}

/// Tags named by a cleanup's preview.
const PREVIEWED: usize = 100;

#[derive(Serialize, ToSchema)]
pub struct CleanupPreview {
    /// How many tags would go.
    pub removed: usize,
    /// Of how many.
    pub tags_count: usize,
    /// The first hundred that would go, the last pushed first.
    pub tags: Vec<CleanupPreviewTag>,
}

#[derive(Serialize, ToSchema)]
pub struct CleanupPreviewTag {
    pub repository_id: i64,
    /// Its image, below the project's path: `""` for the project's own.
    pub repository: String,
    pub name: String,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// What a cleanup policy would remove if it ran now (Maintainers only): nothing is saved or deleted.
#[utoipa::path(post, path = "/api/v1/projects/{id}/registry/cleanup/preview", request_body = CleanupPolicy, responses((status = 200, body = CleanupPreview)), tag = "registry")]
pub async fn preview_cleanup(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
    Json(policy): Json<CleanupPolicy>,
) -> ApiResult<Json<CleanupPreview>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    check_policy(&policy)?;
    let plan = crate::registry::cleanup_plan(&state, p.id, &policy).await?;
    let mut tags: Vec<CleanupPreviewTag> = plan
        .remove
        .into_iter()
        .flat_map(|r| {
            r.tags.into_iter().map(move |t| CleanupPreviewTag {
                repository_id: r.repository_id,
                repository: r.repository.clone(),
                name: t.name,
                updated_at: t.updated_at,
            })
        })
        .collect();
    let removed = tags.len();
    tags.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
    tags.truncate(PREVIEWED);
    Ok(Json(CleanupPreview { removed, tags_count: plan.tags_count, tags }))
}

/// Run the cleanup policy now (it also runs daily): how many tags went.
#[utoipa::path(post, path = "/api/v1/projects/{id}/registry/cleanup", responses((status = 200)), tag = "registry")]
pub async fn run_cleanup(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let removed = crate::registry::cleanup(&state, p.id, Some(&principal)).await?;
    Ok(Json(json!({ "removed": removed })))
}
