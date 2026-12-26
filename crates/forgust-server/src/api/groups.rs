use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Utc};
use forgust_db::access;
use forgust_db::tokens::DeployToken;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::dto::{
    AccessTokenDto, Breadcrumb, GroupDetail, GroupDto, InheritedFrom, InheritedMemberDto, MemberDto, NewToken, OrgPolicyDto, ProjectDto,
    ShareDto,
};
use super::{group_for, load_namespace};
use crate::auth::authz::{GroupAction, can_group, group_level, require_group};
use crate::auth::{Principal, SignedIn, Viewer};
use crate::crypto;
use crate::error::{ApiError, ApiResult};
use crate::services::{self, groups, members};
use crate::state::AppState;

fn parse_visibility(v: &str) -> ApiResult<i16> {
    forgust_db::visibility::parse(v).ok_or_else(|| ApiError::bad("visibility must be private, internal or public"))
}

pub fn parse_level(v: &str) -> ApiResult<i16> {
    access::parse(v).ok_or_else(|| ApiError::bad("access level must be guest, reporter, developer, maintainer or owner"))
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct ListTop {
    /// Only the groups you belong to (yours, not every one you may see).
    #[serde(default)]
    pub member: bool,
    /// The groups at any depth whose name or full path has it, the closest first (at most 20):
    /// a group picker's suggestions.
    #[serde(default)]
    pub search: String,
}

/// How many groups a search answers with.
const SEARCH_LIMIT: i64 = 20;

/// Top-level groups the viewer may see, by name; `member=true` keeps those they belong to.
/// With `search`, the groups at any depth whose name or full path has it, subgroups too.
#[utoipa::path(get, path = "/api/v1/groups", params(ListTop), responses((status = 200, body = [GroupDto])), tag = "groups")]
pub async fn list_top(State(state): State<AppState>, Viewer(p): Viewer, Query(q): Query<ListTop>) -> ApiResult<Json<Vec<GroupDto>>> {
    let uid = p.direct_user().map(|u| u.id);
    let signed_in = p.sees_internal();
    let search = q.search.trim();
    let list = if search.is_empty() {
        forgust_db::namespaces::top_level_visible(&state.db, uid, p.is_admin(), signed_in, q.member).await?
    } else {
        forgust_db::namespaces::search_visible(&state.db, search, uid, p.is_admin(), signed_in, q.member, SEARCH_LIMIT).await?
    };
    Ok(Json(list.iter().map(|n| GroupDto::from(n, &state.cfg)).collect()))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateGroup {
    pub name: String,
    pub path: Option<String>,
    pub parent_id: Option<i64>,
    #[serde(default = "private")]
    pub visibility: String,
    #[serde(default)]
    pub description: String,
}

fn private() -> String {
    "private".into()
}

/// Create a top-level group, or a subgroup of `parent_id` (who may create subgroups there); the creator owns it. Not bots.
#[utoipa::path(post, path = "/api/v1/groups", request_body = CreateGroup, responses((status = 200, body = GroupDto)), tag = "groups")]
pub async fn create(State(state): State<AppState>, SignedIn(_, p): SignedIn, Json(req): Json<CreateGroup>) -> ApiResult<Json<GroupDto>> {
    let path = req.path.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| services::paths::slug(&req.name));
    let ns = groups::create(
        &state,
        &p,
        groups::CreateGroup {
            name: &req.name,
            path: &path,
            parent_id: req.parent_id,
            visibility: parse_visibility(&req.visibility)?,
            description: &req.description,
        },
    )
    .await?;
    Ok(Json(GroupDto::from(&ns, &state.cfg)))
}

/// A group, with the viewer's role and what they may create or manage, its breadcrumbs and, for an organization, its policy.
#[utoipa::path(get, path = "/api/v1/groups/{id}", responses((status = 200, body = GroupDetail)), tag = "groups")]
pub async fn show(State(state): State<AppState>, Viewer(p): Viewer, Path(id): Path<String>) -> ApiResult<Json<GroupDetail>> {
    let ns = group_for(&state, &p, &id, GroupAction::Read).await?;
    let (level, _) = group_level(&state, &p, &ns).await?;
    let ancestors = forgust_db::namespaces::find_many(&state.db, &ns.traversal_ids[..ns.traversal_ids.len().saturating_sub(1)]).await?;
    let policy = (ns.is_group() && ns.parent_id.is_none()).then(|| OrgPolicyDto {
        max_visibility: ns.max_visibility.map(|v| forgust_db::visibility::name(v).into()),
        require_two_factor: ns.require_two_factor,
        project_creation_level: access::name(ns.project_creation_level).into(),
        subgroup_creation_level: access::name(ns.subgroup_creation_level).into(),
    });
    let project = format!("{}/PROJECT", ns.full_path);
    Ok(Json(GroupDetail {
        can_create_project: crate::auth::authz::asking(can_group(&state, &p, GroupAction::CreateProject, &ns)).await?,
        can_create_subgroup: crate::auth::authz::asking(can_group(&state, &p, GroupAction::CreateSubgroup, &ns)).await?,
        can_admin: crate::auth::authz::asking(can_group(&state, &p, GroupAction::Admin, &ns)).await?,
        access_level: access::name(level).into(),
        ancestors: ancestors.iter().map(|a| Breadcrumb { id: a.id, name: a.name.clone(), full_path: a.full_path.clone() }).collect(),
        policy,
        registry: crate::registry::address(&state, &ns.full_path),
        packages: crate::packages::addresses(&state, &project, &project),
        group: GroupDto::from(&ns, &state.cfg),
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateGroup {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub visibility: String,
}

/// Change the group's name, description or visibility (Owners only).
#[utoipa::path(put, path = "/api/v1/groups/{id}", request_body = UpdateGroup, responses((status = 200, body = GroupDto)), tag = "groups")]
pub async fn update(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<UpdateGroup>,
) -> ApiResult<Json<GroupDto>> {
    let ns = load_namespace(&state, &id).await?;
    groups::update(&state, &p, &ns, &req.name, &req.description, parse_visibility(&req.visibility)?).await?;
    let ns = load_namespace(&state, &ns.id.to_string()).await?;
    Ok(Json(GroupDto::from(&ns, &state.cfg)))
}

#[derive(Deserialize, ToSchema)]
pub struct PolicyRequest {
    pub max_visibility: Option<String>,
    pub require_two_factor: bool,
    pub project_creation_level: String,
    pub subgroup_creation_level: String,
}

/// Set an organization's policy: maximum visibility, two-factor, who creates projects and subgroups (Owners of a top-level group).
#[utoipa::path(put, path = "/api/v1/groups/{id}/policy", request_body = PolicyRequest, responses((status = 200)), tag = "groups")]
pub async fn set_policy(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<PolicyRequest>,
) -> ApiResult<Json<Value>> {
    let ns = load_namespace(&state, &id).await?;
    let max = match req.max_visibility.as_deref() {
        None | Some("") => None,
        Some(v) => Some(parse_visibility(v)?),
    };
    groups::set_policy(
        &state,
        &p,
        &ns,
        groups::Policy {
            max_visibility: max,
            require_two_factor: req.require_two_factor,
            project_creation_level: parse_level(&req.project_creation_level)?,
            subgroup_creation_level: parse_level(&req.subgroup_creation_level)?,
        },
    )
    .await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, ToSchema)]
pub struct NewPath {
    pub path: String,
}

/// Change the group's path (Owners only).
#[utoipa::path(post, path = "/api/v1/groups/{id}/path", request_body = NewPath, responses((status = 200, body = GroupDto)), tag = "groups")]
pub async fn rename(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<NewPath>,
) -> ApiResult<Json<GroupDto>> {
    let ns = load_namespace(&state, &id).await?;
    let ns = groups::rename_path(&state, &p, &ns, &req.path).await?;
    Ok(Json(GroupDto::from(&ns, &state.cfg)))
}

#[derive(Deserialize, ToSchema)]
pub struct TransferGroup {
    /// New parent group, or null to make it an org.
    pub parent_id: Option<i64>,
}

/// Move the group under another group, or make it an organization (Owners only).
#[utoipa::path(post, path = "/api/v1/groups/{id}/transfer", request_body = TransferGroup, responses((status = 200, body = GroupDto)), tag = "groups")]
pub async fn transfer(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<TransferGroup>,
) -> ApiResult<Json<GroupDto>> {
    let ns = load_namespace(&state, &id).await?;
    let ns = groups::transfer(&state, &p, &ns, req.parent_id).await?;
    Ok(Json(GroupDto::from(&ns, &state.cfg)))
}

/// Delete the group (Owners only); its subgroups and projects must be gone first.
#[utoipa::path(delete, path = "/api/v1/groups/{id}", responses((status = 200)), tag = "groups")]
pub async fn delete(State(state): State<AppState>, SignedIn(_, p): SignedIn, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let ns = load_namespace(&state, &id).await?;
    groups::delete(&state, &p, &ns).await?;
    Ok(Json(json!({ "ok": true })))
}

/// The direct subgroups of the group that the viewer may see.
#[utoipa::path(get, path = "/api/v1/groups/{id}/subgroups", responses((status = 200, body = [GroupDto])), tag = "groups")]
pub async fn subgroups(State(state): State<AppState>, Viewer(p): Viewer, Path(id): Path<String>) -> ApiResult<Json<Vec<GroupDto>>> {
    let ns = group_for(&state, &p, &id, GroupAction::Read).await?;
    let signed_in = p.sees_internal();
    let list = forgust_db::namespaces::children_visible(&state.db, ns.id, p.direct_user().map(|u| u.id), p.is_admin(), signed_in).await?;
    Ok(Json(list.iter().map(|n| GroupDto::from(n, &state.cfg)).collect()))
}

/// The projects directly in the group that the viewer may see, most recently active first.
#[utoipa::path(get, path = "/api/v1/groups/{id}/projects", responses((status = 200, body = [ProjectDto])), tag = "groups")]
pub async fn projects(State(state): State<AppState>, Viewer(p): Viewer, Path(id): Path<String>) -> ApiResult<Json<Vec<ProjectDto>>> {
    let ns = group_for(&state, &p, &id, GroupAction::Read).await?;
    let signed_in = p.sees_internal();
    let list = forgust_db::projects::in_namespace_visible(&state.db, ns.id, p.direct_user().map(|u| u.id), p.is_admin(), signed_in).await?;
    Ok(Json(ProjectDto::list(&state.db, &list, &state.cfg).await?))
}

/// How many of a group's projects [`project_states`] reports on: the first, most
/// active, that are not archived (the list shows the state of those).
const STATE_LIMIT: usize = 20;

/// How the group's projects are doing, as on their own pages (open merge
/// requests, the default branch's CI, failing while one of its jobs failed at its
/// last run there): one request for the list, not two for each project. Those whose
/// code the viewer may not read are left out.
#[utoipa::path(get, path = "/api/v1/groups/{id}/project_states", responses((status = 200, body = [forgust_db::projects::ProjectState])), tag = "groups")]
pub async fn project_states(
    State(state): State<AppState>,
    Viewer(p): Viewer,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<forgust_db::projects::ProjectState>>> {
    let ns = group_for(&state, &p, &id, GroupAction::Read).await?;
    let list = forgust_db::projects::in_namespace_visible(&state.db, ns.id, p.direct_user().map(|u| u.id), p.is_admin(), p.sees_internal())
        .await?;
    let open = list.iter().filter(|x| !x.archived()).take(STATE_LIMIT);
    let readable = crate::auth::authz::readable(&state, &p, crate::auth::authz::ProjectAction::ReadCode, open).await?;
    Ok(Json(super::broken::project_states(&state, &readable).await?))
}

/// The group's direct members, highest role first (signed-in users who may see the group).
#[utoipa::path(get, path = "/api/v1/groups/{id}/members", responses((status = 200, body = [MemberDto])), tag = "groups")]
pub async fn members(State(state): State<AppState>, Viewer(p): Viewer, Path(id): Path<String>) -> ApiResult<Json<Vec<MemberDto>>> {
    let ns = group_for(&state, &p, &id, GroupAction::Read).await?;
    if p.direct_user().is_none() {
        return Err(ApiError::Unauthorized);
    }
    Ok(Json(forgust_db::members::list(&state.db, "namespace", ns.id).await?.into_iter().map(Into::into).collect()))
}

/// The members of the groups `above` (outermost first) who are not among `direct`: each once,
/// with the highest role one of those groups gives them (the outermost on a tie), highest first.
pub(crate) async fn inherited_members(state: &AppState, above: &[i64], direct: &[i64]) -> ApiResult<Vec<InheritedMemberDto>> {
    let mut found: Vec<(forgust_db::members::Member, InheritedFrom)> = Vec::new();
    for &ns_id in above {
        let Some(ns) = forgust_db::namespaces::find(&state.db, ns_id).await? else { continue };
        if !ns.is_group() {
            continue;
        }
        for m in forgust_db::members::list(&state.db, "namespace", ns.id).await? {
            if direct.contains(&m.user_id) {
                continue;
            }
            let from = InheritedFrom { id: ns.id, name: ns.name.clone(), full_path: ns.full_path.clone() };
            match found.iter_mut().find(|(x, _)| x.user_id == m.user_id) {
                Some(slot) if slot.0.access_level < m.access_level => *slot = (m, from),
                Some(_) => {}
                None => found.push((m, from)),
            }
        }
    }
    found.sort_by(|(a, _), (b, _)| b.access_level.cmp(&a.access_level).then_with(|| a.username.cmp(&b.username)));
    Ok(found.into_iter().map(|(m, from_group)| InheritedMemberDto { member: m.into(), from_group }).collect())
}

/// The members the group gets from the groups above it, who are not its own members: their
/// highest role there and the group that gives it (signed-in users who may see the group).
#[utoipa::path(get, path = "/api/v1/groups/{id}/members/inherited", responses((status = 200, body = [InheritedMemberDto])), tag = "groups")]
pub async fn inherited(
    State(state): State<AppState>,
    Viewer(p): Viewer,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<InheritedMemberDto>>> {
    let ns = group_for(&state, &p, &id, GroupAction::Read).await?;
    if p.direct_user().is_none() {
        return Err(ApiError::Unauthorized);
    }
    let direct: Vec<i64> = forgust_db::members::list(&state.db, "namespace", ns.id).await?.iter().map(|m| m.user_id).collect();
    // the groups above it: its own chain, itself apart
    let above: Vec<i64> = ns.traversal_ids.iter().copied().filter(|&id| id != ns.id).collect();
    Ok(Json(inherited_members(&state, &above, &direct).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct AddMember {
    pub user_id: Option<i64>,
    pub username: Option<String>,
    pub access_level: String,
    /// When the access ends. Left out, a change keeps the end there is; null takes it away.
    #[serde(default, deserialize_with = "crate::v4::nullable")]
    #[schema(value_type = Option<DateTime<Utc>>)]
    pub expires_at: Option<Option<DateTime<Utc>>>,
}

pub async fn resolve_member(state: &AppState, req: &AddMember) -> ApiResult<i64> {
    if let Some(id) = req.user_id {
        return Ok(id);
    }
    let name = req.username.as_deref().ok_or_else(|| ApiError::bad("user_id or username is required"))?;
    Ok(forgust_db::users::find_by_username(&state.db, name).await?.ok_or(ApiError::NotFound)?.id)
}

/// Add a member or change their role (Maintainers; not above their own role).
#[utoipa::path(post, path = "/api/v1/groups/{id}/members", request_body = AddMember, responses((status = 200)), tag = "groups")]
pub async fn add_member(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<AddMember>,
) -> ApiResult<Json<Value>> {
    let ns = load_namespace(&state, &id).await?;
    let uid = resolve_member(&state, &req).await?;
    members::add(&state, &p, members::Source::Group(&ns), uid, parse_level(&req.access_level)?, req.expires_at).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Remove a member (Maintainers, not one above them); anyone may leave. A group keeps at least one Owner.
#[utoipa::path(delete, path = "/api/v1/groups/{id}/members/{user_id}", responses((status = 200)), tag = "groups")]
pub async fn remove_member(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, user_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let ns = load_namespace(&state, &id).await?;
    members::remove(&state, &p, members::Source::Group(&ns), user_id).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Groups this group is shared with (those the viewer may see).
#[utoipa::path(get, path = "/api/v1/groups/{id}/shares", responses((status = 200, body = [ShareDto])), tag = "groups")]
pub async fn shares(State(state): State<AppState>, SignedIn(_, p): SignedIn, Path(id): Path<String>) -> ApiResult<Json<Vec<ShareDto>>> {
    let ns = group_for(&state, &p, &id, GroupAction::Read).await?;
    Ok(Json(visible_shares(&state, &p, forgust_db::links::group_shares(&state.db, ns.id).await?).await?))
}

/// Shares whose invited group the viewer may see: a private group's path is
/// not told to whoever reads a public project.
pub(crate) async fn visible_shares(state: &AppState, p: &Principal, links: Vec<forgust_db::links::ShareLink>) -> ApiResult<Vec<ShareDto>> {
    let mut out = Vec::new();
    for l in links {
        if let Some(g) = forgust_db::namespaces::find(&state.db, l.group_id).await?
            && can_group(state, p, GroupAction::Read, &g).await?
        {
            out.push(l.into());
        }
    }
    Ok(out)
}

#[derive(Deserialize, ToSchema)]
pub struct ShareRequest {
    pub group_id: i64,
    pub max_access_level: String,
    /// When the access ends. Left out, a change keeps the end there is; null takes it away.
    #[serde(default, deserialize_with = "crate::v4::nullable")]
    #[schema(value_type = Option<DateTime<Utc>>)]
    pub expires_at: Option<Option<DateTime<Utc>>>,
}

/// Share the group with another group, capped at a role (Maintainers; not above their own role).
#[utoipa::path(post, path = "/api/v1/groups/{id}/shares", request_body = ShareRequest, responses((status = 200)), tag = "groups")]
pub async fn share(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<ShareRequest>,
) -> ApiResult<Json<Value>> {
    let ns = load_namespace(&state, &id).await?;
    let with = forgust_db::namespaces::find(&state.db, req.group_id).await?.ok_or(ApiError::NotFound)?;
    members::share(&state, &p, members::Source::Group(&ns), &with, parse_level(&req.max_access_level)?, req.expires_at).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Stop sharing the group with another group (Maintainers).
#[utoipa::path(delete, path = "/api/v1/groups/{id}/shares/{group_id}", responses((status = 200)), tag = "groups")]
pub async fn unshare(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, group_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let ns = load_namespace(&state, &id).await?;
    let with = forgust_db::namespaces::find(&state.db, group_id).await?.ok_or(ApiError::NotFound)?;
    members::unshare(&state, &p, members::Source::Group(&ns), &with).await?;
    Ok(Json(json!({ "ok": true })))
}

// ------------------------------------------------------------------ access tokens (bots)

#[derive(Deserialize, ToSchema)]
pub struct CreateAccessToken {
    pub name: String,
    pub access_level: String,
    /// `api` (everything its role may do), `read_api`; the code alone, `read_repository` or `write_repository`; the
    /// registry's images and charts alone, `read_registry` or `write_registry`; the packages alone,
    /// `read_package_registry` or `write_package_registry`; `mcp` (an AI assistant that only reads).
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Project/group access tokens are personal tokens of a bot user that is a member
/// of exactly that project or group (ADR-0015).
pub async fn create_bot_token(
    state: &AppState,
    principal: &Principal,
    source: members::Source<'_>,
    req: CreateAccessToken,
) -> ApiResult<NewToken> {
    if !matches!(principal, Principal::User { scopes: None, .. }) {
        return Err(ApiError::forbidden("tokens can only be created from a signed-in session"));
    }
    if let Some(u) = principal.direct_user() {
        super::user::require_confirmed(state, u)?;
    }
    services::paths::validate_name(&req.name)?;
    check_expiry(req.expires_at)?;
    super::user::check_scopes(&req.scopes)?;
    if req.scopes.iter().any(|s| s == "admin_mode") {
        return Err(ApiError::bad("bots are never administrators: admin_mode does not apply"));
    }
    let level = parse_level(&req.access_level)?;
    let (source_type, source_id) = source.key();
    let mut tx = state.db.begin().await?;
    let bot = crate::services::users::create_bot(&mut tx, source_type, source_id, &req.name).await?;
    tx.commit().await?;
    if let Err(e) = members::add(state, principal, source, bot.id, level, Some(req.expires_at)).await {
        forgust_db::users::delete(&state.db, bot.id).await?;
        return Err(e);
    }
    let token = crypto::random_token(crypto::prefix::PERSONAL);
    let id = forgust_db::tokens::create_pat(
        &state.db,
        bot.id,
        &req.name,
        &crypto::token_hash(&token),
        &crypto::token_prefix(&token),
        &req.scopes,
        req.expires_at,
    )
    .await?;
    services::audit(
        state,
        principal,
        "access_token_created",
        Some((source_type, source_id)),
        json!({ "bot": bot.username, "level": level }),
        None,
    )
    .await;
    Ok(NewToken { id, token, username: Some(bot.username) })
}

pub async fn list_bot_tokens(state: &AppState, source_type: &str, source_id: i64) -> ApiResult<Vec<AccessTokenDto>> {
    let mut out = Vec::new();
    // every member's role in one query (not one per bot)
    let levels: std::collections::HashMap<i64, i16> =
        forgust_db::members::list(&state.db, source_type, source_id).await?.into_iter().map(|m| (m.user_id, m.access_level)).collect();
    // Forgust's own bots' (Renovate, scanners) run tokens are not the project's access tokens
    for bot in forgust_db::users::bots_for(&state.db, source_type, source_id).await?.into_iter().filter(|b| !b.is_builtin_bot()) {
        let level = levels.get(&bot.id).copied().unwrap_or(0);
        for t in forgust_db::tokens::list_pats(&state.db, bot.id).await? {
            out.push(AccessTokenDto {
                bot_user_id: bot.id,
                bot_username: bot.username.clone(),
                name: t.name,
                access_level: access::name(level).into(),
                scopes: t.scopes,
                expires_at: t.expires_at,
                expired: t.expired,
                revoked: t.revoked || bot.state != "active",
                created_at: t.created_at,
                last_used_at: t.last_used_at,
                previous_expires_at: t.previous_expires_at,
                secret_used_at: t.secret_used_at,
            });
        }
    }
    Ok(out)
}

/// Revoking blocks the bot and removes its membership.
/// The bot of one of this project's or group's access tokens, not one of Forgust's own.
async fn bot_of(state: &AppState, source_type: &str, source_id: i64, bot_id: i64) -> ApiResult<forgust_db::users::User> {
    let bots = forgust_db::users::bots_for(&state.db, source_type, source_id).await?;
    bots.into_iter().find(|b| b.id == bot_id && !b.is_builtin_bot()).ok_or(ApiError::NotFound)
}

pub async fn revoke_bot(state: &AppState, principal: &Principal, source: members::Source<'_>, bot_id: i64) -> ApiResult<()> {
    let (source_type, source_id) = source.key();
    let bot = bot_of(state, source_type, source_id, bot_id).await?;
    members::remove(state, principal, source, bot.id).await?;
    forgust_db::users::set_state(&state.db, bot.id, "blocked").await?;
    crate::ci::pipeline::cancel_jobs_of(state, bot.id).await?;
    services::audit(state, principal, "access_token_revoked", Some((source_type, source_id)), json!({ "bot": bot.username }), None).await;
    Ok(())
}

/// A new secret for a machine's access, under the same name and rights.
#[derive(Deserialize, ToSchema)]
pub struct RotateToken {
    /// When the new secret expires; never when left out.
    pub expires_at: Option<DateTime<Utc>>,
    /// For how many hours the secret it replaces still works, so that the machine
    /// can be given the new one: 24 when left out, 168 at most, 0 to stop it at once.
    #[serde(default = "default_overlap")]
    pub overlap_hours: u32,
}

const fn default_overlap() -> u32 {
    24
}
const MAX_OVERLAP_HOURS: u32 = 168;

impl RotateToken {
    /// Until when the secret before works; none: it stops at once.
    fn keep_until(&self) -> ApiResult<Option<DateTime<Utc>>> {
        check_expiry(self.expires_at)?;
        if self.overlap_hours > MAX_OVERLAP_HOURS {
            return Err(ApiError::bad(format!("the old secret can stay for {MAX_OVERLAP_HOURS} hours at most")));
        }
        Ok((self.overlap_hours > 0).then(|| Utc::now() + chrono::Duration::hours(self.overlap_hours.into())))
    }
}

pub(crate) fn check_expiry(at: Option<DateTime<Utc>>) -> ApiResult<()> {
    if at.is_some_and(|at| at <= Utc::now()) { Err(ApiError::bad("the expiry date has passed")) } else { Ok(()) }
}

/// Rotate the token of a project's or group's bot. Whoever does it learns a secret
/// with the bot's role: they need the right to grant that role, and the bot to have
/// no other (somebody may have added it to another project, out of their reach).
pub async fn rotate_bot(
    state: &AppState,
    principal: &Principal,
    source: members::Source<'_>,
    bot_id: i64,
    req: RotateToken,
) -> ApiResult<NewToken> {
    let keep_until = req.keep_until()?;
    let (source_type, source_id) = source.key();
    let bot = bot_of(state, source_type, source_id, bot_id).await?;
    if !bot.is_active() {
        return Err(ApiError::NotFound);
    }
    let gone = || ApiError::conflict("this token no longer works: create a new one");
    let t = forgust_db::tokens::list_pats(&state.db, bot.id).await?.into_iter().find(|t| !t.revoked && !t.expired).ok_or_else(gone)?;
    let level = forgust_db::members::level_of(&state.db, source_type, source_id, bot.id).await?.ok_or_else(gone)?;
    members::may_set(state, principal, source, bot.id, level).await?;
    let mut tx = state.db.begin().await?;
    // its membership ends with the token: both move to the new date, or neither. A
    // revocation meanwhile waits for this row, or took it already.
    if !forgust_db::members::set_expiry(&mut *tx, source_type, source_id, bot.id, level, req.expires_at).await? {
        return Err(gone());
    }
    if forgust_db::members::is_member_elsewhere(&mut *tx, source_type, source_id, bot.id).await? {
        return Err(ApiError::conflict(
            "this token's bot is also a member of another project or group: remove it there, or create a new token",
        ));
    }
    let token = crypto::random_token(crypto::prefix::PERSONAL);
    let (hash, prefix) = (crypto::token_hash(&token), crypto::token_prefix(&token));
    if !forgust_db::tokens::replace_pat_secret(&mut *tx, t.id, &hash, &prefix, req.expires_at, keep_until).await? {
        return Err(gone());
    }
    tx.commit().await?;
    let details = json!({ "bot": bot.username, "overlap_hours": req.overlap_hours });
    services::audit(state, principal, "access_token_rotated", Some((source_type, source_id)), details, None).await;
    Ok(NewToken { id: t.id, token, username: Some(bot.username) })
}

pub async fn rotate_deploy(
    state: &AppState,
    principal: &Principal,
    token_id: i64,
    project_id: Option<i64>,
    namespace_id: Option<i64>,
    req: RotateToken,
) -> ApiResult<NewToken> {
    let keep_until = req.keep_until()?;
    let token = crypto::random_token(crypto::prefix::DEPLOY);
    let (name, username) = forgust_db::tokens::replace_deploy_token_secret(
        &state.db,
        token_id,
        project_id,
        namespace_id,
        &crypto::token_hash(&token),
        &crypto::token_prefix(&token),
        req.expires_at,
        keep_until,
    )
    .await?
    .ok_or(ApiError::NotFound)?;
    let target = services::owner_target(project_id, namespace_id);
    let details = json!({ "name": name, "overlap_hours": req.overlap_hours });
    services::audit(state, principal, "deploy_token_rotated", target, details, None).await;
    Ok(NewToken { id: token_id, token, username: Some(username) })
}

/// Give a group access token a new secret, shown only here; the one before works for `overlap_hours` more (Owners only; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/groups/{id}/access_tokens/{bot_id}/rotate", request_body = RotateToken, responses((status = 200, body = NewToken)), tag = "groups")]
pub async fn rotate_access_token(
    State(state): State<AppState>,
    SignedIn(u, p): SignedIn,
    Path((id, bot_id)): Path<(String, i64)>,
    Json(req): Json<RotateToken>,
) -> ApiResult<Json<NewToken>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &u)?;
    let ns = group_for(&state, &p, &id, GroupAction::Admin).await?;
    Ok(Json(rotate_bot(&state, &p, members::Source::Group(&ns), bot_id, req).await?))
}

/// Give a deploy token of the group a new secret, shown only here; the one before works for `overlap_hours` more (Owners only; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/groups/{id}/deploy_tokens/{token_id}/rotate", request_body = RotateToken, responses((status = 200, body = NewToken)), tag = "groups")]
pub async fn rotate_deploy_token(
    State(state): State<AppState>,
    SignedIn(u, p): SignedIn,
    Path((id, token_id)): Path<(String, i64)>,
    Json(req): Json<RotateToken>,
) -> ApiResult<Json<NewToken>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &u)?;
    let ns = group_for(&state, &p, &id, GroupAction::Admin).await?;
    Ok(Json(rotate_deploy(&state, &p, token_id, None, Some(ns.id), req).await?))
}

/// The group's access tokens, held by its bot members (Owners only).
#[utoipa::path(get, path = "/api/v1/groups/{id}/access_tokens", responses((status = 200, body = [AccessTokenDto])), tag = "groups")]
pub async fn list_access_tokens(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<AccessTokenDto>>> {
    let ns = group_for(&state, &p, &id, GroupAction::Admin).await?;
    Ok(Json(list_bot_tokens(&state, "namespace", ns.id).await?))
}

/// Create a group access token: a bot member with that role, and its token, shown only here (Owners only; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/groups/{id}/access_tokens", request_body = CreateAccessToken, responses((status = 200, body = NewToken)), tag = "groups")]
pub async fn create_access_token(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<CreateAccessToken>,
) -> ApiResult<Json<NewToken>> {
    let ns = group_for(&state, &p, &id, GroupAction::Admin).await?;
    Ok(Json(create_bot_token(&state, &p, members::Source::Group(&ns), req).await?))
}

/// Revoke a group access token: blocks its bot and removes its membership (Owners only).
#[utoipa::path(delete, path = "/api/v1/groups/{id}/access_tokens/{bot_id}", responses((status = 200)), tag = "groups")]
pub async fn revoke_access_token(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, bot_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let ns = group_for(&state, &p, &id, GroupAction::Admin).await?;
    revoke_bot(&state, &p, members::Source::Group(&ns), bot_id).await?;
    Ok(Json(json!({ "ok": true })))
}

// ------------------------------------------------------------------ deploy tokens

#[derive(Deserialize, ToSchema)]
pub struct CreateDeployToken {
    pub name: String,
    /// `read_repository`, `write_repository`, `read_registry`, `write_registry`, `read_package_registry`,
    /// `write_package_registry`.
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

pub async fn create_deploy(
    state: &AppState,
    principal: &Principal,
    project_id: Option<i64>,
    namespace_id: Option<i64>,
    req: CreateDeployToken,
) -> ApiResult<NewToken> {
    services::paths::validate_name(&req.name)?;
    check_expiry(req.expires_at)?;
    const DEPLOY_SCOPES: &[&str] =
        &["read_repository", "write_repository", "read_registry", "write_registry", "read_package_registry", "write_package_registry"];
    if req.scopes.is_empty() || req.scopes.iter().any(|s| !DEPLOY_SCOPES.contains(&s.as_str())) {
        return Err(ApiError::bad(format!("deploy token scopes are {}", DEPLOY_SCOPES.join(", "))));
    }
    let token = crypto::random_token(crypto::prefix::DEPLOY);
    let username = format!("forgust+deploy-token-{}", crypto::random_urlsafe(6).to_lowercase().replace(['-', '_'], "x"));
    let id = forgust_db::tokens::create_deploy_token(
        &state.db,
        &req.name,
        &username,
        &crypto::token_hash(&token),
        &crypto::token_prefix(&token),
        project_id,
        namespace_id,
        &req.scopes,
        req.expires_at,
        principal.id(),
    )
    .await?;
    let target = services::owner_target(project_id, namespace_id);
    services::audit(state, principal, "deploy_token_created", target, json!({ "name": req.name, "scopes": req.scopes }), None).await;
    Ok(NewToken { id, token, username: Some(username) })
}

/// The group's deploy tokens (Owners only).
#[utoipa::path(get, path = "/api/v1/groups/{id}/deploy_tokens", responses((status = 200, body = [DeployToken])), tag = "groups")]
pub async fn list_deploy_tokens(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<DeployToken>>> {
    let ns = group_for(&state, &p, &id, GroupAction::Admin).await?;
    Ok(Json(forgust_db::tokens::list_deploy_tokens(&state.db, None, Some(ns.id)).await?))
}

/// Create a deploy token for the group; the answer is the only time it is shown (Owners only; needs a signed-in browser session).
#[utoipa::path(post, path = "/api/v1/groups/{id}/deploy_tokens", request_body = CreateDeployToken, responses((status = 200, body = NewToken)), tag = "groups")]
pub async fn create_deploy_token(
    State(state): State<AppState>,
    SignedIn(u, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<CreateDeployToken>,
) -> ApiResult<Json<NewToken>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &u)?;
    let ns = group_for(&state, &p, &id, GroupAction::Admin).await?;
    Ok(Json(create_deploy(&state, &p, None, Some(ns.id), req).await?))
}

/// Revoke a deploy token (Owners only).
#[utoipa::path(delete, path = "/api/v1/groups/{id}/deploy_tokens/{token_id}", responses((status = 200)), tag = "groups")]
pub async fn revoke_deploy_token(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, token_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let ns = group_for(&state, &p, &id, GroupAction::Admin).await?;
    if !forgust_db::tokens::revoke_deploy_token(&state.db, token_id, None, Some(ns.id)).await? {
        return Err(ApiError::NotFound);
    }
    services::audit(&state, &p, "deploy_token_revoked", Some(("namespace", ns.id)), json!({ "token_id": token_id }), None).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct Search {
    #[serde(default)]
    pub search: String,
}

pub type SearchQuery = Query<Search>;

/// What the group's organization keeps, against its storage quota.
#[utoipa::path(get, path = "/api/v1/groups/{id}/storage", responses((status = 200, body = super::dto::GroupStorageUse)), tag = "groups")]
pub async fn storage(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<super::dto::GroupStorageUse>> {
    let ns = group_for(&state, &p, &id, GroupAction::Admin).await?;
    let root_id = ns.traversal_ids.first().copied().unwrap_or(ns.id);
    let root = forgust_db::namespaces::find(&state.db, root_id).await?.ok_or(ApiError::NotFound)?;
    // the organisation's figures are its Owners' (not a subgroup's)
    require_group(&state, &p, GroupAction::Admin, &root).await?;
    let quota = match forgust_db::quotas::namespace_own_quota(&state.db, root_id).await? {
        Some(0) => None,
        Some(q) => Some(q),
        None => forgust_db::quotas::default_quota(&state.db).await?,
    };
    Ok(Json(super::dto::GroupStorageUse {
        namespace: root.full_path,
        used: forgust_db::quotas::namespace_used(&state.db, root_id).await?,
        quota,
    }))
}
