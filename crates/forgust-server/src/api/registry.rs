//! The container registry for people (ADR-0022): a project's images, their
//! tags, deleting them, and the cleanup policy. Clients use `/v2/` instead.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderValue;
use axum::response::{IntoResponse, Response};
use forgust_db::registry::{self as rdb, CleanupPolicy, ImageTag, ListedBy, ManifestKind, NewestImage, RepositorySummary, TaggedImage};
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

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ChartsQuery {
    /// Helm charts alone (true), or everything but them (false); all of it by default.
    charts: Option<bool>,
}

/// Container registry of the project: whether it is on, the host and image to push to, its image repositories.
#[utoipa::path(get, path = "/api/v1/projects/{id}/registry", params(ChartsQuery), responses((status = 200, body = RegistryInfo)), tag = "registry")]
pub async fn info(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<ChartsQuery>,
) -> ApiResult<Json<RegistryInfo>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let image = crate::registry::image_of(&state, &p.full_path);
    let repositories = services::images::repositories(&state, p.id, None, q.charts).await?;
    let repositories = repositories.into_iter().map(|r| ImageRepository::of(&state, &p.full_path, r)).collect();
    Ok(Json(RegistryInfo { enabled: state.cfg.registry.enabled, host: crate::registry::host(&state), image, repositories }))
}

pub(crate) async fn repo_of(state: &AppState, project_id: i64, repo_id: i64) -> ApiResult<rdb::Repository> {
    rdb::repository_by_id(&state.db, repo_id).await?.filter(|r| r.project_id == project_id).ok_or(ApiError::NotFound)
}

/// One of the project's image repositories: its size, how many tags it has and the newest.
#[utoipa::path(get, path = "/api/v1/projects/{id}/registry/repositories/{repository_id}", params(ChartsQuery), responses((status = 200, body = ImageRepository)), tag = "registry")]
pub async fn repository(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, repo_id)): Path<(String, i64)>,
    Query(q): Query<ChartsQuery>,
) -> ApiResult<Json<ImageRepository>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let found = services::images::repositories(&state, p.id, Some(repo_id), q.charts).await?.pop().ok_or(ApiError::NotFound)?;
    Ok(Json(ImageRepository::of(&state, &p.full_path, found)))
}

#[derive(Serialize, ToSchema)]
pub struct NewestPush {
    #[serde(flatten)]
    pub image: NewestImage,
    /// What to pull, but for its tag: `host/group/project[/name]`.
    pub location: String,
}

/// The container image the project pushed last under a name (`1.3.0`, `latest`), or under a commit's sha where none has a name, else its last Helm chart; null when it has none.
#[utoipa::path(get, path = "/api/v1/projects/{id}/registry/newest", responses((status = 200, body = Option<NewestPush>)), tag = "registry")]
pub async fn newest(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<Option<NewestPush>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    if !state.cfg.registry.enabled {
        return Ok(Json(None));
    }
    let found = services::images::newest(&state, p.id).await?;
    Ok(Json(found.map(|image| NewestPush { location: crate::registry::location(&state, &p.full_path, &image.repository), image })))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImagesQuery {
    /// Those that have a name (`1.3.0`, `latest`), or those a tag of which says their commit's sha (`e37a083f`, `main-e37a083f`): by default those that have a name, or the others where no image has one.
    by: Option<ListedBy>,
    /// Part of one of its names, or of its shas, as `by` says; a commit's whole sha finds its image too.
    #[serde(default)]
    search: String,
    /// Page, from 1.
    #[serde(default = "super::default_page")]
    page: i64,
    /// At most 100; 50 by default.
    #[serde(default = "tags_per_page")]
    per_page: i64,
    /// Helm charts alone (true), or everything but them (false); all of it by default.
    charts: Option<bool>,
}

#[derive(Serialize, ToSchema)]
pub struct ImagesPage {
    /// What they are listed by.
    pub by: ListedBy,
    pub images: Vec<TaggedImage>,
    /// Tags that match the search, on any of its images: those that are names.
    pub names_count: i64,
    /// Those that say a commit's sha.
    pub shas_count: i64,
}

/// Images of one of the project's image repositories, by their names or by their commits' shas, the last pushed first, a page at a time, each with all its tags: what it runs on, which commit it is of, who pushed it last and from which job; `x-total` counts those listed.
#[utoipa::path(get, path = "/api/v1/projects/{id}/registry/repositories/{repository_id}/images", params(ImagesQuery), responses((status = 200, body = ImagesPage, headers(("x-total" = usize, description = "Images a tag of which matches the search")))), tag = "registry")]
pub async fn images(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, repo_id)): Path<(String, i64)>,
    Query(q): Query<ImagesQuery>,
) -> ApiResult<Response> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let repo = repo_of(&state, p.id, repo_id).await?;
    let (limit, offset) = super::page_window(q.page, q.per_page);
    let search = q.search.trim();
    services::images::look_at_all(&state, p.id).await?;
    let by = match q.by {
        Some(by) => by,
        None if q.charts == Some(true) => ListedBy::Name,
        None => rdb::listed_by(&state.db, repo.id).await?,
    };
    let (mut images, found) = tokio::try_join!(
        rdb::tagged_images(&state.db, repo.id, search, q.charts, by, limit, offset),
        rdb::count_images(&state.db, repo.id, search, q.charts, by)
    )?;
    let listed = images.iter_mut().map(|i| (i.digest.as_str(), &mut i.platforms, &mut i.kind));
    services::images::fill_platforms(&state, repo.id, listed).await?;
    // a signature says the digest it signs
    let of_commits = images.iter_mut().filter(|i| i.kind == ManifestKind::Image);
    let of_commits = of_commits.map(|i| (i.said.as_deref(), &mut i.sha, &mut i.commit_title));
    services::images::fill_commits(&state, p.id, of_commits).await;
    let mut r = Json(ImagesPage { by, images, names_count: found.names, shas_count: found.shas }).into_response();
    r.headers_mut().insert("x-total", HeaderValue::from(found.images));
    Ok(r)
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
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
    let listed = tags.iter_mut().map(|t| (t.digest.as_str(), &mut t.platforms, &mut t.kind));
    services::images::fill_platforms(&state, repo.id, listed).await?;
    let of_commits =
        tags.iter_mut().filter(|t| t.kind == ManifestKind::Image).map(|t| (t.said.as_deref(), &mut t.sha, &mut t.commit_title));
    services::images::fill_commits(&state, p.id, of_commits).await;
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
    let listed = std::iter::once((tag.digest.as_str(), &mut tag.platforms, &mut tag.kind));
    services::images::fill_platforms(&state, repo.id, listed).await?;
    if tag.kind == ManifestKind::Image {
        let of_commit = std::iter::once((tag.said.as_deref(), &mut tag.sha, &mut tag.commit_title));
        services::images::fill_commits(&state, p.id, of_commit).await;
    }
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

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeleteQuery {
    /// Only its Helm charts (true), or all but them (false), where it holds both; all of it by default.
    charts: Option<bool>,
}

/// Delete an image repository with all its tags (its layers go with the next sweep).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/registry/repositories/{repository_id}", params(DeleteQuery), responses((status = 200)), tag = "registry")]
pub async fn delete_repository(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, repo_id)): Path<(String, i64)>,
    Query(q): Query<DeleteQuery>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let repo = repo_of(&state, p.id, repo_id).await?;
    services::images::look_at_all(&state, p.id).await?;
    let mut tx = state.db.begin().await?;
    rdb::delete_repository(&mut tx, repo.id, q.charts).await?;
    tx.commit().await?;
    let event = if q.charts == Some(true) { "registry_chart_deleted" } else { "registry_repository_deleted" };
    services::audit(&state, &principal, event, Some(("project", p.id)), json!({ "repository": repo.name }), None).await;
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
    let before = rdb::cleanup_policy(&state.db, p.id).await?;
    rdb::set_cleanup_policy(&state.db, p.id, &policy).await?;
    let details = services::settings_change(&before, &policy);
    services::audit(&state, &principal, "registry_cleanup_policy_changed", Some(("project", p.id)), details, None).await;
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
    /// The first hundred that would go: those of an image together, its names first, the last pushed first, then its signatures.
    pub tags: Vec<CleanupPreviewTag>,
}

#[derive(Serialize, ToSchema)]
pub struct CleanupPreviewTag {
    pub repository_id: i64,
    /// Its image, below the project's path: `""` for the project's own.
    pub repository: String,
    pub name: String,
    /// Whether it says a commit's sha (`e37a083f`, `main-e37a083f`); else it is a name.
    pub is_sha: bool,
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
    let mut plan = crate::registry::cleanup_plan(&state, p.id, &policy).await?;
    plan.remove.sort_by_key(|m| std::cmp::Reverse(m.tags.iter().map(|t| t.updated_at).max()));
    let gone = || plan.remove.iter().chain(&plan.with_them);
    let tags = gone().flat_map(|m| {
        m.tags.iter().map(|t| CleanupPreviewTag {
            repository_id: m.repository_id,
            repository: m.repository.clone(),
            name: t.name.clone(),
            is_sha: t.is_sha,
            updated_at: t.updated_at,
        })
    });
    Ok(Json(CleanupPreview {
        removed: gone().map(|m| m.tags.len()).sum(),
        tags_count: plan.tags_count,
        tags: tags.take(PREVIEWED).collect(),
    }))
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
