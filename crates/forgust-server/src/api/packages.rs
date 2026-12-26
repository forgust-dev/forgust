//! A project's packages for people (ADR-0034): what it publishes, their versions, yanking and
//! deleting them. pip, uv and twine use `/api/v4/projects/{id}/packages/pypi` instead.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::Method;
use axum::response::Response;
use forgust_db::packages::{self as pdb, PYPI, Package, PackageFile, PackageVersion};
use forgust_db::projects::Project;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::project_for;
use crate::auth::authz::ProjectAction;
use crate::auth::{Principal, SignedIn, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::packages::python::{self, PythonMetadata};
use crate::render;
use crate::services;
use crate::state::AppState;

/// The longest reason for a yank.
const MAX_REASON: usize = 500;

#[derive(Serialize, ToSchema)]
pub struct PackageSummary {
    #[serde(flatten)]
    pub package: Package,
    /// The version an install picks: the newest one neither yanked nor a pre-release, else the newest there is.
    pub latest: PackageVersion,
    pub versions_count: i64,
    /// Bytes of all its files.
    pub size: i64,
}

#[derive(Serialize, ToSchema)]
pub struct PackagesInfo {
    pub enabled: bool,
    /// Where Python packages are published; their index is at `simple/` below.
    pub python: Option<String>,
    /// The last published first.
    pub packages: Vec<PackageSummary>,
}

/// The one an install picks of `versions`, which holds one at least.
fn latest(versions: &[PackageVersion]) -> Option<&PackageVersion> {
    python::latest(versions, |v| (&v.version, v.yanked_at.is_some()))
}

/// The project's Python packages, each with the version an install picks, and the address to publish them at.
#[utoipa::path(get, path = "/api/v1/projects/{id}/packages", responses((status = 200, body = PackagesInfo)), tag = "packages")]
pub async fn list(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<PackagesInfo>> {
    let p = project_for(&state, &v, &id, ProjectAction::PullPackages).await?;
    let mut by_package: std::collections::HashMap<i64, Vec<PackageVersion>> = Default::default();
    for v in pdb::versions(&state.db, p.id, PYPI, None).await? {
        by_package.entry(v.package_id).or_default().push(v);
    }
    let mut packages: Vec<(_, PackageSummary)> = Vec::new();
    for package in pdb::list(&state.db, p.id, PYPI).await? {
        let versions = by_package.remove(&package.id).unwrap_or_default();
        // one deleted since they were listed has none
        let Some(latest) = latest(&versions).cloned() else { continue };
        let published = versions.iter().map(|v| v.created_at).max();
        let (versions_count, size) = (versions.len() as i64, versions.iter().map(|v| v.size).sum());
        packages.push((published, PackageSummary { package, latest, versions_count, size }));
    }
    packages.sort_by_key(|(published, _)| std::cmp::Reverse(*published));
    Ok(Json(PackagesInfo {
        enabled: state.cfg.packages.enabled,
        python: crate::packages::python_address(&state, p.id),
        packages: packages.into_iter().map(|(_, s)| s).collect(),
    }))
}

#[derive(Serialize, ToSchema)]
pub struct PackageDetail {
    #[serde(flatten)]
    pub package: Package,
    /// The version an install picks.
    pub latest: String,
    /// The newest first, by the format's own order.
    pub versions: Vec<PackageVersion>,
}

async fn package_of(state: &AppState, p: &Project, id: i64) -> ApiResult<(Package, Vec<PackageVersion>)> {
    let package = pdb::find(&state.db, p.id, id).await?.ok_or(ApiError::NotFound)?;
    let mut versions = pdb::versions(&state.db, p.id, &package.format, Some(id)).await?;
    versions.sort_by_cached_key(|v| std::cmp::Reverse(python::version(&v.version)));
    Ok((package, versions))
}

/// One of the project's packages, with all its versions.
#[utoipa::path(get, path = "/api/v1/projects/{id}/packages/{package_id}", responses((status = 200, body = PackageDetail)), tag = "packages")]
pub async fn show(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, package_id)): Path<(String, i64)>,
) -> ApiResult<Json<PackageDetail>> {
    let p = project_for(&state, &v, &id, ProjectAction::PullPackages).await?;
    let (package, versions) = package_of(&state, &p, package_id).await?;
    let latest = latest(&versions).ok_or(ApiError::NotFound)?.version.clone();
    Ok(Json(PackageDetail { package, latest, versions }))
}

#[derive(Serialize, ToSchema)]
pub struct PackageVersionDetail {
    pub package: Package,
    pub version: PackageVersion,
    /// The version an install picks.
    pub latest: String,
    /// Where it is published; its index is at `simple/` below. None while the package registry is off.
    pub python: Option<String>,
    pub about: PythonMetadata,
    /// Its README, rendered.
    pub readme_html: Option<String>,
    pub files: Vec<PackageFile>,
}

/// One version of a package, by any way to write it (`1.0`, `v1.0.0`).
async fn version_of(state: &AppState, p: &Project, package_id: i64, version: &str) -> ApiResult<(Package, PackageVersion, String)> {
    let (package, versions) = package_of(state, p, package_id).await?;
    let latest = latest(&versions).ok_or(ApiError::NotFound)?.version.clone();
    let wanted = python::version(version).ok_or(ApiError::NotFound)?;
    let found = versions.into_iter().find(|v| python::version(&v.version).as_ref() == Some(&wanted));
    Ok((package, found.ok_or(ApiError::NotFound)?, latest))
}

/// A version of a package: what it says of itself, its README, its files.
#[utoipa::path(get, path = "/api/v1/projects/{id}/packages/{package_id}/versions/{version}", responses((status = 200, body = PackageVersionDetail)), tag = "packages")]
pub async fn version(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, package_id, version)): Path<(String, i64, String)>,
) -> ApiResult<Json<PackageVersionDetail>> {
    let p = project_for(&state, &v, &id, ProjectAction::PullPackages).await?;
    let (package, version, latest) = version_of(&state, &p, package_id, &version).await?;
    let described = pdb::described(&state.db, version.id).await?.ok_or(ApiError::NotFound)?;
    let files = pdb::files(&state.db, package.id, Some(version.id)).await?;
    let readme_html = match described.readme {
        Some(text) => Some(readme(&state, &p, text, described.readme_type).await?),
        None => None,
    };
    Ok(Json(PackageVersionDetail {
        package,
        version,
        latest,
        python: crate::packages::python_address(&state, p.id),
        about: serde_json::from_value(described.metadata).unwrap_or_default(),
        readme_html,
        files,
    }))
}

/// Markdown as the project's own README is shown, its links read in the default branch; anything
/// else (reStructuredText, when it does not say) as it is written.
async fn readme(state: &AppState, p: &Project, text: String, kind: Option<String>) -> ApiResult<String> {
    let markdown = kind.is_some_and(|k| k.trim_start().to_ascii_lowercase().starts_with("text/markdown"));
    if !markdown || text.len() as u64 > state.cfg.limits.max_render_bytes as u64 {
        return Ok(format!("<pre>{}</pre>", render::escape_html(&text)));
    }
    let (hl, images) = (state.highlighter.clone(), state.images.clone());
    let (project_url, git_ref) = (format!("/{}", p.full_path), p.default_branch.clone().unwrap_or_else(|| "HEAD".into()));
    tokio::task::spawn_blocking(move || {
        let extras = render::MarkdownExtras { images: images.as_ref(), code: Some(&hl) };
        render::markdown_with(&text, &project_url, &git_ref, "", extras)
    })
    .await
    .map_err(|e| ApiError::Internal(e.into()))
}

/// Download a file of a package.
#[utoipa::path(get, path = "/api/v1/projects/{id}/packages/{package_id}/files/{file_id}", responses((status = 200)), tag = "packages")]
pub async fn file(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    method: Method,
    Path((id, package_id, file_id)): Path<(String, i64, i64)>,
) -> ApiResult<Response> {
    let p = project_for(&state, &v, &id, ProjectAction::PullPackages).await?;
    let f = pdb::stored_by_id(&state.db, p.id, package_id, file_id).await?.ok_or(ApiError::NotFound)?;
    crate::packages::download(&state, &f, &method).await?.ok_or(ApiError::NotFound)
}

#[derive(Deserialize, ToSchema)]
pub struct YankPackage {
    /// Shown to who installs it all the same (`broken on Windows`).
    pub reason: Option<String>,
}

async fn changed(state: &AppState, principal: &Principal, p: &Project, event: &str, mut details: Value, package: &Package) {
    details["format"] = json!(package.format);
    details["package"] = json!(package.name);
    services::audit(state, principal, event, Some(("project", p.id)), details, None).await;
    crate::packages::changed(state, p.id);
}

/// Yank a version (Developers): installs no longer pick it, only who asks for that very version gets it. Again, with another reason, to change the reason.
#[utoipa::path(post, path = "/api/v1/projects/{id}/packages/{package_id}/versions/{version}/yank", request_body = YankPackage, responses((status = 200)), tag = "packages")]
pub async fn yank(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, package_id, version)): Path<(String, i64, String)>,
    Json(req): Json<YankPackage>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::PushPackages).await?;
    let (package, version, _) = version_of(&state, &p, package_id, &version).await?;
    // one line: an index gives it in an attribute
    let reason = req.reason.map(|r| r.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|r| !r.is_empty());
    if reason.as_ref().is_some_and(|r| r.chars().count() > MAX_REASON) {
        return Err(ApiError::bad(format!("a reason has at most {MAX_REASON} characters")));
    }
    if !pdb::yank(&state.db, package.id, version.id, reason.as_deref()).await? {
        return Err(ApiError::NotFound);
    }
    changed(&state, &principal, &p, "package_yanked", json!({ "version": version.version, "reason": reason }), &package).await;
    Ok(Json(json!({ "ok": true })))
}

/// Offer a yanked version again (Developers).
#[utoipa::path(post, path = "/api/v1/projects/{id}/packages/{package_id}/versions/{version}/unyank", responses((status = 200)), tag = "packages")]
pub async fn unyank(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, package_id, version)): Path<(String, i64, String)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::PushPackages).await?;
    let (package, version, _) = version_of(&state, &p, package_id, &version).await?;
    if pdb::unyank(&state.db, package.id, version.id).await? {
        changed(&state, &principal, &p, "package_unyanked", json!({ "version": version.version }), &package).await;
    }
    Ok(Json(json!({ "ok": true })))
}

/// Delete a version with its files (Maintainers): their names cannot be published again. Yanking is enough for one that is only broken.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/packages/{package_id}/versions/{version}", responses((status = 200)), tag = "packages")]
pub async fn delete_version(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, package_id, version)): Path<(String, i64, String)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let (package, version, _) = version_of(&state, &p, package_id, &version).await?;
    let mut tx = state.db.begin().await?;
    let gone = pdb::delete_version(&mut tx, package.id, version.id).await?;
    tx.commit().await?;
    if !gone {
        return Err(ApiError::NotFound);
    }
    changed(&state, &principal, &p, "package_version_deleted", json!({ "version": version.version }), &package).await;
    Ok(Json(json!({ "ok": true })))
}

/// Delete a package with all its versions (Maintainers): their files' names cannot be published again.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/packages/{package_id}", responses((status = 200)), tag = "packages")]
pub async fn delete(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, package_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let package = pdb::find(&state.db, p.id, package_id).await?.ok_or(ApiError::NotFound)?;
    if !pdb::delete(&state.db, p.id, package.id).await? {
        return Err(ApiError::NotFound);
    }
    changed(&state, &principal, &p, "package_deleted", json!({}), &package).await;
    Ok(Json(json!({ "ok": true })))
}
