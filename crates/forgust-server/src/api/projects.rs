use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Utc};
use forgust_db::audit::AuditEvent;
use forgust_db::ssh_keys::DeployKey;
use forgust_db::tokens::DeployToken;
use forgust_storage::{ObjectFormat, RefFormat};
use russh::keys::ssh_key::LineEnding;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::dto::{
    AccessTokenDto, Breadcrumb, InheritedMemberDto, MemberDto, NewToken, ProjectDetail, ProjectDto, ProtectedBranchDto, ShareDto,
};
use super::groups::{
    AddMember, CreateAccessToken, CreateDeployToken, RotateToken, ShareRequest, check_expiry, create_bot_token, create_deploy,
    list_bot_tokens, parse_level, resolve_member, revoke_bot, rotate_bot, rotate_deploy,
};
use super::{Paging, load_namespace, load_project, project_for};
use crate::auth::authz::{ProjectAction, project_role};
use crate::auth::{Principal, SignedIn, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::services::{self, members, projects};
use crate::state::AppState;

/// Public projects, and internal ones for signed-in users, most recently active first; `search` filters by path.
#[utoipa::path(get, path = "/api/v1/projects", responses((status = 200, body = [ProjectDto])), tag = "projects")]
pub async fn explore(State(state): State<AppState>, Viewer(p): Viewer, Query(pg): Query<Paging>) -> ApiResult<Json<Vec<ProjectDto>>> {
    let signed_in = p.sees_internal();
    let list = forgust_db::projects::explore(&state.db, signed_in, &pg.search, pg.limit(), pg.offset()).await?;
    Ok(Json(ProjectDto::list(&state.db, &list, &state.cfg).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateProject {
    pub namespace_id: Option<i64>,
    pub name: String,
    pub path: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default = "private")]
    pub visibility: String,
    pub default_branch: Option<String>,
    /// `files` (default) or `reftable` (ADR-0011).
    pub ref_format: Option<String>,
    /// `sha1` (default) or `sha256`: the hash the repository names its
    /// objects with. Permanent; a SHA-256 project can't be mirrored to or
    /// from a SHA-1 repository.
    pub object_format: Option<String>,
}

fn private() -> String {
    "private".into()
}

/// A repository format chosen at creation: its default when absent or empty.
fn repo_format<F: Default>(given: Option<&str>, parse: fn(&str) -> Option<F>, error: &'static str) -> ApiResult<F> {
    match given {
        None | Some("") => Ok(F::default()),
        Some(f) => parse(f).ok_or_else(|| ApiError::bad(error)),
    }
}

/// Create a project in a namespace (your own by default) with its default branch protected (who may create projects there).
/// In a group you get the Maintainer role on it, or keep a higher one you have there: its visibility, its path and its
/// deletion stay with the group's Owners.
#[utoipa::path(post, path = "/api/v1/projects", request_body = CreateProject, responses((status = 200, body = ProjectDto)), tag = "projects")]
pub async fn create(
    State(state): State<AppState>,
    SignedIn(u, p): SignedIn,
    Json(req): Json<CreateProject>,
) -> ApiResult<Json<ProjectDto>> {
    let ns_id = req.namespace_id.or(u.namespace_id).ok_or_else(|| ApiError::bad("namespace_id is required"))?;
    let ns = load_namespace(&state, &ns_id.to_string()).await?;
    let path = req.path.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| services::paths::slug(&req.name));
    let ref_format = repo_format(req.ref_format.as_deref(), RefFormat::parse, "ref_format must be files or reftable")?;
    let object_format = repo_format(req.object_format.as_deref(), ObjectFormat::parse, "object_format must be sha1 or sha256")?;
    let proj = projects::create(
        &state,
        &p,
        &ns,
        projects::CreateProject {
            name: &req.name,
            path: &path,
            description: &req.description,
            visibility: forgust_db::visibility::parse(&req.visibility).ok_or_else(|| ApiError::bad("bad visibility"))?,
            default_branch: req.default_branch.as_deref(),
            ref_format,
            object_format,
        },
    )
    .await?;
    // just created: nobody starred it yet
    Ok(Json(ProjectDto::from(&proj, &state.cfg, 0)))
}

/// Archive the project: read-only for everyone until its Owner unarchives it.
#[utoipa::path(post, path = "/api/v1/projects/{id}/archive", responses((status = 200)), tag = "projects")]
pub async fn archive(State(state): State<AppState>, SignedIn(_, p): SignedIn, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    set_archived(&state, &p, &id, true).await
}

/// Unarchive the project (Owners only).
#[utoipa::path(post, path = "/api/v1/projects/{id}/unarchive", responses((status = 200)), tag = "projects")]
pub async fn unarchive(State(state): State<AppState>, SignedIn(_, p): SignedIn, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    set_archived(&state, &p, &id, false).await
}

async fn set_archived(state: &AppState, p: &crate::auth::Principal, id: &str, archived: bool) -> ApiResult<Json<Value>> {
    let proj = project_for(state, p, id, ProjectAction::Own).await?;
    let at = forgust_db::projects::set_archived(&state.db, proj.id, archived).await?;
    crate::services::audit(
        state,
        p,
        if archived { "project_archived" } else { "project_unarchived" },
        Some(("project", proj.id)),
        json!({}),
        None,
    )
    .await;
    state.events.publish(crate::events::Event::Push { project_id: proj.id, refs: vec![] });
    Ok(Json(json!({ "archived_at": at })))
}

/// How the project is doing, as its line in a list of projects says: its open merge requests, and
/// its default branch's CI, failing while one of its jobs failed at its last run there (anyone who
/// can read the code).
#[utoipa::path(get, path = "/api/v1/projects/{id}/state", responses((status = 200, body = forgust_db::projects::ProjectState)), tag = "projects")]
pub async fn project_state(
    State(state): State<AppState>,
    Viewer(p): Viewer,
    Path(id): Path<String>,
) -> ApiResult<Json<forgust_db::projects::ProjectState>> {
    let proj = project_for(&state, &p, &id, ProjectAction::ReadCode).await?;
    let found = super::broken::project_states(&state, &[&proj]).await?;
    found.into_iter().next().map(Json).ok_or(ApiError::NotFound)
}

/// A project, with the viewer's role and what they may do, its breadcrumbs and pull mirror source.
#[utoipa::path(get, path = "/api/v1/projects/{id}", responses((status = 200, body = ProjectDetail)), tag = "projects")]
pub async fn show(State(state): State<AppState>, Viewer(p): Viewer, Path(id): Path<String>) -> ApiResult<Json<ProjectDetail>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Read).await?;
    Ok(Json(detail(&state, &p, &proj).await?))
}

/// A project as `p`, who may read it, sees it.
pub(super) async fn detail(state: &AppState, p: &Principal, proj: &forgust_db::projects::Project) -> ApiResult<ProjectDetail> {
    let role = project_role(state, p, proj).await?;
    let ancestors = forgust_db::namespaces::find_many(&state.db, &proj.traversal_ids).await?;
    let empty = state.storage.is_empty(proj.id).await.unwrap_or(true);
    let pull_mirror = if role.can_read_code { forgust_db::project_mirrors::pulled_from(&state.db, proj.id).await? } else { None };
    let registry = crate::registry::address(state, &proj.full_path);
    let packages = crate::packages::addresses(state, &proj.id.to_string(), &proj.full_path);
    let mut registry_parts = Vec::new();
    if role.can_read_code && registry.is_some() {
        registry_parts = forgust_db::registry::parts(&state.db, proj.id).await?;
    }
    let mut package_formats = Vec::new();
    if role.can_pull_packages && packages.is_some() && forgust_db::packages::any(&state.db, proj.id, forgust_db::packages::PYPI).await? {
        package_formats.push(forgust_db::packages::PYPI);
    }
    Ok(ProjectDetail {
        access_level: forgust_db::access::name(if role.bypass { 0 } else { role.level }).into(),
        can_read_code: role.can_read_code,
        can_push: role.can_push,
        can_write_repository: role.can_push && pull_mirror.is_none(),
        // archived: settings are read-only too (the Owner keeps unarchive, transfer, delete)
        can_admin: p.direct_user().is_some() && role.level >= forgust_db::access::MAINTAINER && !proj.archived(),
        can_own: p.direct_user().is_some() && role.level >= forgust_db::access::OWNER,
        empty_repo: empty,
        ancestors: ancestors.iter().map(Breadcrumb::from).collect(),
        redirects: if role.level >= forgust_db::access::MAINTAINER {
            forgust_db::routes::redirects_for(&state.db, "project", proj.id).await?
        } else {
            vec![]
        },
        storage_warning: if role.can_push { forgust_db::quotas::warning(&state.db, proj.id).await? } else { None },
        pull_mirror,
        starred: match p.direct_user() {
            Some(u) => forgust_db::stars::starred(&state.db, u.id, proj.id).await?,
            None => false,
        },
        registry_parts,
        package_formats,
        registry,
        packages,
        project: ProjectDto::with_stars(&state.db, proj, &state.cfg).await?,
    })
}

#[derive(Serialize, ToSchema)]
pub struct StarDto {
    /// The viewer starred it.
    pub starred: bool,
    /// How many people starred it.
    pub star_count: i64,
}

/// Star a project: it comes first in your switcher and on your Projects page, and counts in its stars (not from a CI job).
#[utoipa::path(put, path = "/api/v1/projects/{id}/star", responses((status = 200, body = StarDto)), tag = "projects")]
pub async fn star(State(state): State<AppState>, SignedIn(u, p): SignedIn, Path(id): Path<String>) -> ApiResult<Json<StarDto>> {
    set_star(&state, &u, &p, &id, true).await
}

/// Take your star back from a project.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/star", responses((status = 200, body = StarDto)), tag = "projects")]
pub async fn unstar(State(state): State<AppState>, SignedIn(u, p): SignedIn, Path(id): Path<String>) -> ApiResult<Json<StarDto>> {
    set_star(&state, &u, &p, &id, false).await
}

/// A person's own star, on a project they may read; twice the same changes nothing.
async fn set_star(
    state: &AppState,
    u: &forgust_db::users::User,
    p: &crate::auth::Principal,
    id: &str,
    starred: bool,
) -> ApiResult<Json<StarDto>> {
    if p.direct_user().is_none() {
        return Err(ApiError::Unauthorized);
    }
    let proj = project_for(state, p, id, ProjectAction::Read).await?;
    forgust_db::stars::set(&state.db, u.id, proj.id, starred).await?;
    Ok(Json(StarDto { starred, star_count: forgust_db::stars::count(&state.db, proj.id).await? }))
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateProject {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub visibility: String,
    pub default_branch: Option<String>,
}

/// Change the project's name, description, visibility or default branch (Maintainers; visibility is the Owners' call).
#[utoipa::path(put, path = "/api/v1/projects/{id}", request_body = UpdateProject, responses((status = 200, body = ProjectDto)), tag = "projects")]
pub async fn update(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<UpdateProject>,
) -> ApiResult<Json<ProjectDto>> {
    let proj = load_project(&state, &id).await?;
    let vis = forgust_db::visibility::parse(&req.visibility).ok_or_else(|| ApiError::bad("bad visibility"))?;
    projects::update(&state, &p, &proj, &req.name, &req.description, vis, req.default_branch.as_deref()).await?;
    let proj = load_project(&state, &proj.id.to_string()).await?;
    Ok(Json(ProjectDto::with_stars(&state.db, &proj, &state.cfg).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct NewPath {
    pub path: String,
}

/// Change the project's path (Owners only).
#[utoipa::path(post, path = "/api/v1/projects/{id}/path", request_body = NewPath, responses((status = 200, body = ProjectDto)), tag = "projects")]
pub async fn rename(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<NewPath>,
) -> ApiResult<Json<ProjectDto>> {
    let proj = load_project(&state, &id).await?;
    let proj = projects::rename_path(&state, &p, &proj, &req.path).await?;
    Ok(Json(ProjectDto::with_stars(&state.db, &proj, &state.cfg).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct TransferProject {
    pub namespace_id: i64,
}

/// Move the project to another namespace (Owners only, and who may create projects there).
#[utoipa::path(post, path = "/api/v1/projects/{id}/transfer", request_body = TransferProject, responses((status = 200, body = ProjectDto)), tag = "projects")]
pub async fn transfer(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<TransferProject>,
) -> ApiResult<Json<ProjectDto>> {
    let proj = load_project(&state, &id).await?;
    let target = load_namespace(&state, &req.namespace_id.to_string()).await?;
    let proj = projects::transfer(&state, &p, &proj, &target).await?;
    Ok(Json(ProjectDto::with_stars(&state.db, &proj, &state.cfg).await?))
}

/// Delete the project (Owners only).
#[utoipa::path(delete, path = "/api/v1/projects/{id}", responses((status = 200)), tag = "projects")]
pub async fn delete(State(state): State<AppState>, SignedIn(_, p): SignedIn, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let proj = load_project(&state, &id).await?;
    projects::delete(&state, &p, &proj).await?;
    Ok(Json(json!({ "ok": true })))
}

/// The project's direct members, highest role first (signed-in users who may see the project).
#[utoipa::path(get, path = "/api/v1/projects/{id}/members", responses((status = 200, body = [MemberDto])), tag = "projects")]
pub async fn members(State(state): State<AppState>, SignedIn(_, p): SignedIn, Path(id): Path<String>) -> ApiResult<Json<Vec<MemberDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Read).await?;
    Ok(Json(forgust_db::members::list(&state.db, "project", proj.id).await?.into_iter().map(Into::into).collect()))
}

/// The members the project gets from its groups, who are not its own members: their highest role
/// there and the group that gives it (signed-in users who may see the project).
#[utoipa::path(get, path = "/api/v1/projects/{id}/members/inherited", responses((status = 200, body = [InheritedMemberDto])), tag = "projects")]
pub async fn inherited_members(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<InheritedMemberDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Read).await?;
    let direct: Vec<i64> = forgust_db::members::list(&state.db, "project", proj.id).await?.iter().map(|m| m.user_id).collect();
    Ok(Json(super::groups::inherited_members(&state, &proj.traversal_ids, &direct).await?))
}

/// Add a member or change their role (Maintainers; not above their own role).
#[utoipa::path(post, path = "/api/v1/projects/{id}/members", request_body = AddMember, responses((status = 200)), tag = "projects")]
pub async fn add_member(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<AddMember>,
) -> ApiResult<Json<Value>> {
    let proj = load_project(&state, &id).await?;
    let uid = resolve_member(&state, &req).await?;
    members::add(&state, &p, members::Source::Project(&proj), uid, parse_level(&req.access_level)?, req.expires_at).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Remove a member (Maintainers, not one above them); anyone may leave.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/members/{user_id}", responses((status = 200)), tag = "projects")]
pub async fn remove_member(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, user_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let proj = load_project(&state, &id).await?;
    members::remove(&state, &p, members::Source::Project(&proj), user_id).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Groups the project is shared with (those the viewer may see).
#[utoipa::path(get, path = "/api/v1/projects/{id}/shares", responses((status = 200, body = [ShareDto])), tag = "projects")]
pub async fn shares(State(state): State<AppState>, SignedIn(_, p): SignedIn, Path(id): Path<String>) -> ApiResult<Json<Vec<ShareDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Read).await?;
    Ok(Json(super::groups::visible_shares(&state, &p, forgust_db::links::project_shares(&state.db, proj.id).await?).await?))
}

/// Share the project with a group, capped at a role (Maintainers; not above their own role).
#[utoipa::path(post, path = "/api/v1/projects/{id}/shares", request_body = ShareRequest, responses((status = 200)), tag = "projects")]
pub async fn share(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<ShareRequest>,
) -> ApiResult<Json<Value>> {
    let proj = load_project(&state, &id).await?;
    let with = forgust_db::namespaces::find(&state.db, req.group_id).await?.ok_or(ApiError::NotFound)?;
    members::share(&state, &p, members::Source::Project(&proj), &with, parse_level(&req.max_access_level)?, req.expires_at).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Stop sharing the project with a group (Maintainers).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/shares/{group_id}", responses((status = 200)), tag = "projects")]
pub async fn unshare(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, group_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let proj = load_project(&state, &id).await?;
    let with = forgust_db::namespaces::find(&state.db, group_id).await?.ok_or(ApiError::NotFound)?;
    members::unshare(&state, &p, members::Source::Project(&proj), &with).await?;
    Ok(Json(json!({ "ok": true })))
}

// ------------------------------------------------------------------ protected branches

/// The project's branch protection rules (who may read the code).
#[utoipa::path(get, path = "/api/v1/projects/{id}/protected_branches", responses((status = 200, body = [ProtectedBranchDto])), tag = "projects")]
pub async fn protected_branches(
    State(state): State<AppState>,
    Viewer(p): Viewer,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<ProtectedBranchDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::ReadCode).await?;
    Ok(Json(forgust_db::protected_branches::list(&state.db, proj.id).await?.into_iter().map(Into::into).collect()))
}

#[derive(Deserialize, ToSchema)]
pub struct ProtectBranch {
    /// Branch name or glob, e.g. `release/*`.
    pub name: String,
    /// `no_one`, `developer` or `maintainer`.
    #[serde(default = "maintainer")]
    pub push_access_level: String,
    #[serde(default = "maintainer")]
    pub merge_access_level: String,
    #[serde(default)]
    pub allow_force_push: bool,
    #[serde(default)]
    pub allow_deploy_keys: bool,
    /// Merge requests into it need an approval from the code owners of the
    /// files they change (`CODEOWNERS`).
    #[serde(default)]
    pub code_owner_approval_required: bool,
}

fn maintainer() -> String {
    "maintainer".into()
}

fn push_level(s: &str) -> ApiResult<i16> {
    match s {
        "no_one" => Ok(0),
        "developer" => Ok(30),
        "maintainer" => Ok(40),
        _ => Err(ApiError::bad("level must be no_one, developer or maintainer")),
    }
}

/// Protect branches matching a name or glob, or change their rule (Maintainers).
#[utoipa::path(post, path = "/api/v1/projects/{id}/protected_branches", request_body = ProtectBranch, responses((status = 200, body = [ProtectedBranchDto])), tag = "projects")]
pub async fn protect_branch(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<ProtectBranch>,
) -> ApiResult<Json<Vec<ProtectedBranchDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    if req.name.is_empty()
        || req.name.len() > 255
        || req.name.starts_with('-')
        || req.name.contains("..")
        || globset::Glob::new(&req.name).is_err()
    {
        return Err(ApiError::bad("invalid branch name or pattern"));
    }
    let (push, merge) = (push_level(&req.push_access_level)?, push_level(&req.merge_access_level)?);
    let previous =
        forgust_db::protected_branches::list(&state.db, proj.id).await?.into_iter().find(|b| b.name == req.name).map(|b| branch_rule(&b));
    let pb =
        forgust_db::protected_branches::upsert(&state.db, proj.id, &req.name, push, merge, req.allow_force_push, req.allow_deploy_keys)
            .await?;
    forgust_db::protected_branches::set_code_owner_approval(&state.db, pb, req.code_owner_approval_required).await?;
    services::audit(
        &state,
        &p,
        "branch_protected",
        Some(("project", proj.id)),
        json!({
            "name": req.name,
            "push": push,
            "merge": merge,
            "force_push": req.allow_force_push,
            "deploy_keys": req.allow_deploy_keys,
            "code_owner_approval": req.code_owner_approval_required,
            "previous": previous,
        }),
        None,
    )
    .await;
    Ok(Json(forgust_db::protected_branches::list(&state.db, proj.id).await?.into_iter().map(Into::into).collect()))
}

/// Remove a branch protection rule (Maintainers).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/protected_branches/{pb_id}", responses((status = 200)), tag = "projects")]
pub async fn unprotect_branch(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, pb_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    let previous = forgust_db::protected_branches::list(&state.db, proj.id).await?.into_iter().find(|b| b.id == pb_id);
    if !forgust_db::protected_branches::delete(&state.db, proj.id, pb_id).await? {
        return Err(ApiError::NotFound);
    }
    let details = json!({ "id": pb_id, "name": previous.as_ref().map(|b| &b.name), "previous": previous.as_ref().map(branch_rule) });
    services::audit(&state, &p, "branch_unprotected", Some(("project", proj.id)), details, None).await;
    Ok(Json(json!({ "ok": true })))
}

/// What a branch rule allowed, for the audit log (levels as stored).
fn branch_rule(b: &forgust_db::protected_branches::ProtectedBranch) -> Value {
    json!({
        "push": b.push_access_level,
        "merge": b.merge_access_level,
        "force_push": b.allow_force_push,
        "deploy_keys": b.allow_deploy_keys,
        "code_owner_approval": b.code_owner_approval_required,
    })
}

// ------------------------------------------------------------------ deploy keys and tokens

/// The project's deploy keys (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/deploy_keys", responses((status = 200, body = [DeployKey])), tag = "projects")]
pub async fn deploy_keys(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<DeployKey>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(forgust_db::ssh_keys::deploy_keys_for_project(&state.db, proj.id).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct AddDeployKey {
    pub title: String,
    pub key: String,
    #[serde(default)]
    pub can_push: bool,
    /// Until when it reaches this project; no end when left out.
    pub expires_at: Option<DateTime<Utc>>,
}

/// Add a deploy key, or attach one another project uses; one this project has takes the new rights and expiry, and keeps its title (Maintainers; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/projects/{id}/deploy_keys", request_body = AddDeployKey, responses((status = 200, body = DeployKey)), tag = "projects")]
pub async fn add_deploy_key(
    State(state): State<AppState>,
    SignedIn(u, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<AddDeployKey>,
) -> ApiResult<Json<DeployKey>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &u)?;
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    check_expiry(req.expires_at)?;
    let (key, fp) = super::user::parse_public_key(&req.key)?;
    // expired keys too: an expired personal key still holds its fingerprint
    let key_id = match forgust_db::ssh_keys::find_including_expired(&state.db, &fp).await? {
        // an existing deploy key can be attached to more projects; a user key cannot
        Some(k) if k.kind == "deploy" => k.id,
        Some(_) => return Err(ApiError::conflict("this key is already used as a personal key")),
        None => {
            forgust_db::ssh_keys::insert(&state.db, "deploy", None, &req.title, &key, &fp, None, forgust_db::ssh_keys::KeyUsage::Auth)
                .await?
        }
    };
    forgust_db::ssh_keys::link_deploy_key(&state.db, key_id, proj.id, req.can_push, req.expires_at, p.id()).await?;
    audit_key_added(&state, &p, proj.id, &fp, req.can_push).await;
    let keys = forgust_db::ssh_keys::deploy_keys_for_project(&state.db, proj.id).await?;
    Ok(Json(keys.into_iter().find(|k| k.id == key_id).ok_or(ApiError::NotFound)?))
}

async fn audit_key_added(state: &AppState, p: &Principal, project_id: i64, fingerprint: &str, can_push: bool) {
    let details = json!({ "fingerprint": fingerprint, "can_push": can_push });
    services::audit(state, p, "deploy_key_added", Some(("project", project_id)), details, None).await;
}

#[derive(Deserialize, ToSchema)]
pub struct GenerateDeployKey {
    pub title: String,
    #[serde(default)]
    pub can_push: bool,
    /// Until when it reaches this project; no end when left out.
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
pub struct GeneratedDeployKey {
    pub id: i64,
    pub fingerprint: String,
    /// The private half, as OpenSSH keeps it in a file: in this answer alone, kept nowhere here.
    pub private_key: String,
}

/// Make a key pair for a machine and add it as a deploy key: only this answer holds its private half (Maintainers; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/projects/{id}/deploy_keys/generate", request_body = GenerateDeployKey, responses((status = 200, body = GeneratedDeployKey)), tag = "projects")]
pub async fn generate_deploy_key(
    State(state): State<AppState>,
    SignedIn(u, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<GenerateDeployKey>,
) -> ApiResult<Json<GeneratedDeployKey>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &u)?;
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    check_expiry(req.expires_at)?;
    let mut key = crate::ssh::new_key()?;
    // what `ssh-keygen -l` says of the file, found on a machine later: where it leads
    key.set_comment(proj.full_path.as_str());
    let (public, fingerprint) = super::user::parse_public_key(&key.public_key().to_openssh().map_err(anyhow::Error::from)?)?;
    let private_key = key.to_openssh(LineEnding::LF).map_err(anyhow::Error::from)?.to_string();
    let mut tx = state.db.begin().await?;
    let id = forgust_db::ssh_keys::insert(
        &mut *tx,
        "deploy",
        None,
        &req.title,
        &public,
        &fingerprint,
        None,
        forgust_db::ssh_keys::KeyUsage::Auth,
    )
    .await?;
    forgust_db::ssh_keys::link_deploy_key(&mut *tx, id, proj.id, req.can_push, req.expires_at, p.id()).await?;
    tx.commit().await?;
    audit_key_added(&state, &p, proj.id, &fingerprint, req.can_push).await;
    Ok(Json(GeneratedDeployKey { id, fingerprint, private_key }))
}

/// Detach a deploy key from the project (Maintainers); a key no project uses any more is deleted.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/deploy_keys/{key_id}", responses((status = 200)), tag = "projects")]
pub async fn remove_deploy_key(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, key_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    if !forgust_db::ssh_keys::unlink_deploy_key(&state.db, key_id, proj.id).await? {
        return Err(ApiError::NotFound);
    }
    forgust_db::ssh_keys::delete_orphan_deploy_key(&state.db, key_id).await?;
    services::audit(&state, &p, "deploy_key_removed", Some(("project", proj.id)), json!({ "key_id": key_id }), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// The project's deploy tokens (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/deploy_tokens", responses((status = 200, body = [DeployToken])), tag = "projects")]
pub async fn list_deploy_tokens(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<DeployToken>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(forgust_db::tokens::list_deploy_tokens(&state.db, Some(proj.id), None).await?))
}

/// Create a deploy token; the answer is the only time it is shown (Maintainers; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/projects/{id}/deploy_tokens", request_body = CreateDeployToken, responses((status = 200, body = NewToken)), tag = "projects")]
pub async fn create_deploy_token(
    State(state): State<AppState>,
    SignedIn(u, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<CreateDeployToken>,
) -> ApiResult<Json<NewToken>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &u)?;
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(create_deploy(&state, &p, Some(proj.id), None, req).await?))
}

/// Revoke a deploy token (Maintainers).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/deploy_tokens/{token_id}", responses((status = 200)), tag = "projects")]
pub async fn revoke_deploy_token(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, token_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    if !forgust_db::tokens::revoke_deploy_token(&state.db, token_id, Some(proj.id), None).await? {
        return Err(ApiError::NotFound);
    }
    services::audit(&state, &p, "deploy_token_revoked", Some(("project", proj.id)), json!({ "token_id": token_id }), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// Give a deploy token a new secret, shown only here; the one before works for `overlap_hours` more (Maintainers; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/projects/{id}/deploy_tokens/{token_id}/rotate", request_body = RotateToken, responses((status = 200, body = NewToken)), tag = "projects")]
pub async fn rotate_deploy_token(
    State(state): State<AppState>,
    SignedIn(u, p): SignedIn,
    Path((id, token_id)): Path<(String, i64)>,
    Json(req): Json<RotateToken>,
) -> ApiResult<Json<NewToken>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &u)?;
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(rotate_deploy(&state, &p, token_id, Some(proj.id), None, req).await?))
}

/// Give a project access token a new secret, shown only here; the one before works for `overlap_hours` more (Maintainers who may grant its role; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/projects/{id}/access_tokens/{bot_id}/rotate", request_body = RotateToken, responses((status = 200, body = NewToken)), tag = "projects")]
pub async fn rotate_access_token(
    State(state): State<AppState>,
    SignedIn(u, p): SignedIn,
    Path((id, bot_id)): Path<(String, i64)>,
    Json(req): Json<RotateToken>,
) -> ApiResult<Json<NewToken>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &u)?;
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(rotate_bot(&state, &p, members::Source::Project(&proj), bot_id, req).await?))
}

/// The project's access tokens, held by its bot members (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/access_tokens", responses((status = 200, body = [AccessTokenDto])), tag = "projects")]
pub async fn list_access_tokens(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<AccessTokenDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(list_bot_tokens(&state, "project", proj.id).await?))
}

/// Create a project access token: a bot member with that role, and its token, shown only here (Maintainers; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/projects/{id}/access_tokens", request_body = CreateAccessToken, responses((status = 200, body = NewToken)), tag = "projects")]
pub async fn create_access_token(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<CreateAccessToken>,
) -> ApiResult<Json<NewToken>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(create_bot_token(&state, &p, members::Source::Project(&proj), req).await?))
}

/// Revoke a project access token: blocks its bot and removes its membership (Maintainers).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/access_tokens/{bot_id}", responses((status = 200)), tag = "projects")]
pub async fn revoke_access_token(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, bot_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    revoke_bot(&state, &p, members::Source::Project(&proj), bot_id).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditQuery {
    /// Only events older than this event id (the next page).
    before: Option<i64>,
}

/// The project's audit log, newest first, 100 events at a time (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/audit", params(AuditQuery), responses((status = 200, body = [AuditEvent])), tag = "projects")]
pub async fn audit_log(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Vec<AuditEvent>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(forgust_db::audit::list(&state.db, Some("project"), Some(proj.id), 100, q.before).await?))
}

#[derive(Deserialize)]
pub struct UsersQuery {
    #[serde(default)]
    search: String,
}

/// People who can be assigned or asked to review (Reporter+), for pickers.
#[utoipa::path(get, path = "/api/v1/projects/{id}/users", responses((status = 200, body = [forgust_db::people::UserBrief])), tag = "projects")]
pub async fn users(
    State(state): State<AppState>,
    // who works on a project is for signed-in people, as `/users` and members
    SignedIn(_, v): SignedIn,
    Path(id): Path<String>,
    Query(q): Query<UsersQuery>,
) -> ApiResult<Json<Vec<forgust_db::people::UserBrief>>> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    let search = q.search.trim().trim_start_matches('@');
    Ok(Json(forgust_db::people::project_users(&state.db, p.id, forgust_db::access::REPORTER, search, 20).await?))
}

// ------------------------------------------------------------------ protected tags

#[derive(serde::Serialize, ToSchema)]
pub struct ProtectedTagDto {
    pub id: i64,
    pub name: String,
    /// `no_one`, `developer` or `maintainer`.
    pub create_access_level: String,
    /// Deploy keys that may push create them too.
    pub allow_deploy_keys: bool,
}

impl From<forgust_db::protected_branches::ProtectedTag> for ProtectedTagDto {
    fn from(t: forgust_db::protected_branches::ProtectedTag) -> Self {
        ProtectedTagDto {
            id: t.id,
            name: t.name,
            create_access_level: crate::api::dto::push_level_name(t.create_access_level).into(),
            allow_deploy_keys: t.allow_deploy_keys,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct ProtectTag {
    /// Tag name or glob, e.g. `v*`.
    pub name: String,
    /// `no_one`, `developer` or `maintainer`.
    #[serde(default = "maintainer")]
    pub create_access_level: String,
    /// Deploy keys that may push create them too.
    #[serde(default)]
    pub allow_deploy_keys: bool,
}

/// The project's tag protection rules (who may read the code).
#[utoipa::path(get, path = "/api/v1/projects/{id}/protected_tags", responses((status = 200, body = [ProtectedTagDto])), tag = "projects")]
pub async fn protected_tags(
    State(state): State<AppState>,
    Viewer(p): Viewer,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<ProtectedTagDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::ReadCode).await?;
    Ok(Json(forgust_db::protected_branches::tags(&state.db, proj.id).await?.into_iter().map(Into::into).collect()))
}

/// Protect tags matching a name or glob (Maintainers).
#[utoipa::path(post, path = "/api/v1/projects/{id}/protected_tags", request_body = ProtectTag, responses((status = 200, body = [ProtectedTagDto])), tag = "projects")]
pub async fn protect_tag(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<ProtectTag>,
) -> ApiResult<Json<Vec<ProtectedTagDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    let level = push_level(&req.create_access_level)?;
    services::protected_refs::protect_tag(&state, &p, &proj, &req.name, level, Some(req.allow_deploy_keys)).await?;
    Ok(Json(forgust_db::protected_branches::tags(&state.db, proj.id).await?.into_iter().map(Into::into).collect()))
}

/// Remove a tag protection rule (Maintainers).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/protected_tags/{pt_id}", responses((status = 200)), tag = "projects")]
pub async fn unprotect_tag(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, pt_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    services::protected_refs::unprotect_tag(&state, &p, &proj, pt_id).await?;
    Ok(Json(json!({ "ok": true })))
}

/// What the project keeps in the blob store (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/storage", responses((status = 200, body = super::dto::ProjectStorageUse)), tag = "projects")]
pub async fn storage(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<super::dto::ProjectStorageUse>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    let kinds = forgust_db::releases::storage_use(&state.db, proj.id).await?;
    let total = forgust_db::quotas::project_used(&state.db, proj.id).await?;
    let limits = forgust_db::quotas::limits(&state.db, proj.id).await?.ok_or(ApiError::NotFound)?;
    let namespace = match limits.namespace_quota {
        Some(q) => Some(super::dto::QuotaUse {
            name: limits.root_path.clone(),
            used: forgust_db::quotas::namespace_used(&state.db, limits.root_id).await?,
            quota: q,
        }),
        None => None,
    };
    Ok(Json(super::dto::ProjectStorageUse {
        repository_bytes: total
            - kinds.uploads_bytes
            - kinds.artifacts_bytes
            - kinds.lfs_bytes
            - kinds.registry_bytes
            - kinds.packages_bytes,
        total_bytes: total,
        quota: limits.project_quota.map(|q| super::dto::QuotaUse { name: proj.full_path.clone(), used: total, quota: q }),
        namespace,
        kinds,
    }))
}

/// The project's Pages site.
#[derive(Serialize, ToSchema)]
pub struct PagesInfo {
    /// The instance serves sites (`pages.domain` is set).
    pub enabled: bool,
    /// Where the site is (or would be).
    pub url: Option<String>,
    /// Only public projects' sites are served.
    pub public: bool,
    pub deployment: Option<forgust_db::pages::PagesDeployment>,
}

/// The project's Pages site: whether the instance serves sites, its URL and current deployment (who may read the code).
#[utoipa::path(get, path = "/api/v1/projects/{id}/pages", responses((status = 200, body = PagesInfo)), tag = "projects")]
pub async fn pages(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<PagesInfo>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    Ok(Json(PagesInfo {
        enabled: state.cfg.pages.enabled(),
        url: state.cfg.pages.url(&p.full_path),
        public: p.visibility == forgust_db::visibility::PUBLIC,
        deployment: forgust_db::pages::deployment(&state.db, p.id).await?,
    }))
}

/// Take the site down (Maintainers); the next Pages job puts it back.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/pages", responses((status = 200)), tag = "projects")]
pub async fn remove_pages(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let mut conn = state.db.acquire().await?;
    if !forgust_db::pages::remove(&mut conn, p.id).await? {
        return Err(ApiError::NotFound);
    }
    services::audit(&state, &principal, "pages_removed", Some(("project", p.id)), json!({}), None).await;
    Ok(Json(json!({ "removed": true })))
}
