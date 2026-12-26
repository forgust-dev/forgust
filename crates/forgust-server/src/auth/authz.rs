//! The one authorization function (ADR-0015): `can(principal, action, resource)`.
//! Handlers never compare roles themselves.

use forgust_db::access::{DEVELOPER, GUEST, MAINTAINER, OWNER, REPORTER};
use forgust_db::namespaces::Namespace;
use forgust_db::projects::Project;
use forgust_db::visibility::{INTERNAL, PUBLIC};
use serde_json::json;

use super::Principal;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectAction {
    /// See that the project exists (name, description).
    Read,
    /// Clone, browse files and history.
    ReadCode,
    /// Read and write internal comments, see the confidential issues of
    /// others: Reporter and up.
    ReadInternal,
    /// Push (protected branches are checked again in the pre-receive hook).
    Push,
    /// Pull its images and charts.
    PullImages,
    /// Push them, and delete them.
    PushImages,
    /// Install its packages.
    PullPackages,
    /// Publish them, and yank them.
    PushPackages,
    /// Manage members, protected branches, deploy keys, tokens.
    Admin,
    /// Rename the path, transfer, delete.
    Own,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupAction {
    Read,
    CreateProject,
    CreateSubgroup,
    ManageMembers,
    Admin,
    Own,
}

/// Effective role of a principal on a project, after visibility and policy.
#[derive(Debug, Clone, Copy)]
pub struct ProjectRole {
    /// Membership level (0 = none). Admins get Owner via bypass.
    pub level: i16,
    pub bypass: bool,
    /// The membership level alone, without the bypass.
    own: i16,
    pub can_read: bool,
    pub can_read_code: bool,
    pub can_push: bool,
    pub can_pull_images: bool,
    pub can_push_images: bool,
    pub can_pull_packages: bool,
    pub can_push_packages: bool,
}

impl ProjectRole {
    /// Whether `action`, allowed, is so by an administrator's rights alone: their own role would
    /// not have been enough. Never for what only reads, which is not audited.
    fn bypassed_for(&self, action: ProjectAction) -> bool {
        let needed = match action {
            ProjectAction::Read
            | ProjectAction::ReadCode
            | ProjectAction::ReadInternal
            | ProjectAction::PullImages
            | ProjectAction::PullPackages => return false,
            ProjectAction::Push | ProjectAction::PushImages | ProjectAction::PushPackages => DEVELOPER,
            ProjectAction::Admin => MAINTAINER,
            ProjectAction::Own => OWNER,
        };
        self.bypass && self.own < needed
    }
}

fn visible_by_visibility(principal: &Principal, visibility: i16) -> bool {
    match visibility {
        PUBLIC => true,
        INTERNAL => principal.sees_internal(),
        _ => false,
    }
}

pub async fn project_role(state: &AppState, principal: &Principal, project: &Project) -> ApiResult<ProjectRole> {
    let open = visible_by_visibility(principal, project.visibility);
    let mut role = ProjectRole {
        level: 0,
        bypass: false,
        own: 0,
        can_read: open,
        can_read_code: open,
        can_push: false,
        can_pull_images: open,
        can_push_images: false,
        can_pull_packages: open,
        can_push_packages: false,
    };
    match principal {
        Principal::Anonymous => {}
        Principal::User { user, scopes } => {
            let root = project.traversal_ids.first().copied().unwrap_or(project.namespace_id);
            let (level, require_2fa) = forgust_db::authz::project_level_and_2fa(&state.db, user.id, project.id, root).await?;
            let level = level.unwrap_or(0);
            if level > 0 && require_2fa && !user.is_bot() && !user.two_factor() && !user.is_admin {
                return Err(ApiError::TwoFactorRequired);
            }
            role.level = level;
            role.own = level;
            if principal.is_admin() && level < OWNER {
                role.level = OWNER;
                role.bypass = true;
            }
            role.can_read |= role.level >= GUEST;
            role.can_read_code |= role.level >= REPORTER;
            role.can_push = role.level >= DEVELOPER;
            // the same role for the images and the packages; a token's scopes open each apart
            role.can_pull_images = role.can_read_code;
            role.can_push_images = role.can_push;
            role.can_pull_packages = role.can_read_code;
            role.can_push_packages = role.can_push;
            if let Some(scopes) = scopes {
                // token scopes narrow what the user could do (what an access token opens is said by
                // `opens`, web/src/components/machineRights.ts)
                let any = |of: &[&str]| scopes.iter().any(|s| of.contains(&s.as_str()));
                role.can_read_code &= any(&["api", "read_api", "read_repository", "write_repository", "mcp"]);
                // `mcp_write` (OAuth consent for an MCP client): REST refuses it (see
                // `Viewer`), so it writes through MCP's tools, git and the registry (code mode's
                // `execute_api` calls REST as `api` instead, see `mcp::Caller::api_principal`)
                role.can_push &= any(&["api", "write_repository", "mcp_write"]);
                let pulls = any(&["api", "read_api", "read_registry", "write_registry", "mcp"]);
                // `docker login` is one sign-in for the whole registry: what anyone pulls without
                // one is not refused to a token for the scope it lacks
                role.can_pull_images &= pulls || project.visibility == PUBLIC;
                role.can_push_images &= pulls && any(&["api", "write_registry", "mcp_write"]);
                // one pair of scopes for the packages of every format
                let installs = any(&["api", "read_api", "read_package_registry", "write_package_registry", "mcp"]);
                role.can_pull_packages &= installs || project.visibility == PUBLIC;
                role.can_push_packages &= installs && any(&["api", "write_package_registry", "mcp_write"]);
            }
        }
        Principal::DeployKey { key_id } => {
            if let Some(can_push) = forgust_db::ssh_keys::deploy_key_access(&state.db, *key_id, project.id).await? {
                role.can_read = true;
                role.can_read_code = true;
                role.can_push = can_push;
            }
        }
        Principal::DeployToken { token } => {
            let applies = token.project_id == Some(project.id) || token.namespace_id.is_some_and(|ns| project.traversal_ids.contains(&ns));
            if applies {
                let any = |of: &[&str]| token.scopes.iter().any(|s| of.contains(&s.as_str()));
                let read = any(&["read_repository", "write_repository"]);
                role.can_read |= read;
                role.can_read_code |= read;
                role.can_push = any(&["write_repository"]);
                role.can_pull_images |= any(&["read_registry", "write_registry"]);
                role.can_push_images = any(&["write_registry"]);
                role.can_pull_packages |= any(&["read_package_registry", "write_package_registry"]);
                role.can_push_packages = any(&["write_package_registry"]);
            }
        }
        Principal::Job { project_id, user, .. } => {
            // its own project, or one whose job token allowlist names it
            // (read-only, and never more than the job's user may see). An
            // administrator's job keeps their powers in its own project only: a
            // job runs whatever the repository says, so its token reaches other
            // projects with the administrator's memberships alone.
            let own = *project_id == project.id;
            if own || forgust_db::ci::job_token_allowed(&state.db, project.id, *project_id).await? {
                let level = forgust_db::authz::project_level(&state.db, user.id, project.id).await?.unwrap_or(0);
                role.can_read = own || level > 0 || open;
                role.can_read_code = level >= REPORTER || open || (own && user.is_admin);
                role.can_pull_images = role.can_read_code;
                role.can_pull_packages = role.can_read_code;
                // to its own project's images and packages alone, when its user may push
                role.can_push_images = own && (level >= DEVELOPER || user.is_admin);
                role.can_push_packages = role.can_push_images;
            }
        }
    }
    // archived: read-only for everyone (its Owner may still unarchive, transfer, delete)
    if project.archived() {
        role.can_push = false;
        role.can_push_images = false;
        role.can_push_packages = false;
    }
    Ok(role)
}

pub const ARCHIVED: &str = "this project is archived: it is read-only (its Owner can unarchive it in Settings)";

/// Refuse writes to an archived project, for writes that need less than
/// `Push` (comments, issues, reactions, uploads, approvals...).
pub fn writable(project: &Project) -> ApiResult<()> {
    if project.archived() { Err(ApiError::forbidden(ARCHIVED)) } else { Ok(()) }
}

/// What `role` lets the principal do (no queries).
pub fn allows(principal: &Principal, role: &ProjectRole, action: ProjectAction, project: &Project) -> bool {
    match action {
        ProjectAction::Read => role.can_read,
        ProjectAction::ReadCode => role.can_read_code,
        ProjectAction::ReadInternal => principal.direct_user().is_some() && role.level >= REPORTER,
        ProjectAction::Push => role.can_push,
        ProjectAction::PullImages => role.can_pull_images,
        ProjectAction::PushImages => role.can_push_images,
        ProjectAction::PullPackages => role.can_pull_packages,
        ProjectAction::PushPackages => role.can_push_packages,
        ProjectAction::Admin => principal.direct_user().is_some() && role.level >= MAINTAINER && !project.archived(),
        ProjectAction::Own => principal.direct_user().is_some() && role.level >= OWNER,
    }
}

/// `can(principal, action, project)`. Admin bypasses on write actions are audited.
pub async fn can_project(state: &AppState, principal: &Principal, action: ProjectAction, project: &Project) -> ApiResult<bool> {
    let role = project_role(state, principal, project).await?;
    let ok = allows(principal, &role, action, project);
    if ok && role.bypassed_for(action) {
        audit_bypass(state, principal, "project", project.id, &format!("{action:?}")).await;
    }
    Ok(ok)
}

/// Of a list of projects, those the principal may `action` on, in the list's order, checked a
/// few at a time. One in a group that requires two-factor authentication they lack is left out,
/// not the whole list with it.
pub async fn readable<'a>(
    state: &AppState,
    principal: &Principal,
    action: ProjectAction,
    projects: impl IntoIterator<Item = &'a Project>,
) -> ApiResult<Vec<&'a Project>> {
    // in chunks with `join_all`, not a buffered stream: that one's borrows make a handler's
    // future fail axum's `Send` bound
    let projects: Vec<_> = projects.into_iter().collect();
    let mut out = Vec::new();
    for chunk in projects.chunks(8) {
        let checked = futures::future::join_all(chunk.iter().map(|p| can_project(state, principal, action, p))).await;
        for (p, ok) in chunk.iter().zip(checked) {
            match ok {
                Ok(true) => out.push(*p),
                Ok(false) | Err(ApiError::TwoFactorRequired) => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(out)
}

/// Like [`can_project`], but hides projects the principal cannot see (404) and
/// returns 403 when it can see but not act (the role worked out once).
pub async fn require_project(state: &AppState, principal: &Principal, action: ProjectAction, project: &Project) -> ApiResult<()> {
    let role = project_role(state, principal, project).await?;
    if allows(principal, &role, action, project) {
        if role.bypassed_for(action) {
            audit_bypass(state, principal, "project", project.id, &format!("{action:?}")).await;
        }
        return Ok(());
    }
    if action != ProjectAction::Read && allows(principal, &role, ProjectAction::Read, project) {
        return Err(if matches!(principal, Principal::Anonymous) {
            ApiError::Unauthorized
        } else if project.archived()
            && matches!(action, ProjectAction::Push | ProjectAction::PushImages | ProjectAction::PushPackages | ProjectAction::Admin)
        {
            ApiError::forbidden(ARCHIVED)
        } else {
            ApiError::forbidden("insufficient permissions")
        });
    }
    Err(ApiError::NotFound)
}

/// The principal's level in `ns` and, when an administrator's rights raised it, their own.
pub async fn group_level(state: &AppState, principal: &Principal, ns: &Namespace) -> ApiResult<(i16, Option<i16>)> {
    let Some(user) = principal.direct_user() else { return Ok((0, None)) };
    let (level, require_2fa) = forgust_db::authz::namespace_level_and_2fa(&state.db, user.id, ns.id, ns.root_id()).await?;
    let level = level.unwrap_or(0);
    if level > 0 && require_2fa && !user.is_bot() && !user.two_factor() && !user.is_admin {
        return Err(ApiError::TwoFactorRequired);
    }
    if principal.is_admin() && level < OWNER {
        return Ok((OWNER, Some(level)));
    }
    Ok((level, None))
}

/// Whether `action`, allowed, is so by an administrator's rights alone (`own`: from
/// [`group_level`]). Never for a read, which is not audited.
async fn group_bypassed(state: &AppState, principal: &Principal, action: GroupAction, ns: &Namespace, own: Option<i16>) -> ApiResult<bool> {
    let Some(own) = own.filter(|_| action != GroupAction::Read) else { return Ok(false) };
    Ok(!group_allows(state, principal, action, ns, own).await?)
}

pub async fn can_group(state: &AppState, principal: &Principal, action: GroupAction, ns: &Namespace) -> ApiResult<bool> {
    let (level, own) = group_level(state, principal, ns).await?;
    let ok = group_allows(state, principal, action, ns, level).await?;
    if ok && group_bypassed(state, principal, action, ns, own).await? {
        audit_bypass(state, principal, "namespace", ns.id, &format!("{action:?}")).await;
    }
    Ok(ok)
}

/// What `level` (from [`group_level`]) lets the principal do in `ns`.
async fn group_allows(state: &AppState, principal: &Principal, action: GroupAction, ns: &Namespace, level: i16) -> ApiResult<bool> {
    let root_policy = || async {
        // the group itself when it is the organisation
        if ns.root_id() == ns.id {
            return Ok::<_, ApiError>((ns.project_creation_level, ns.subgroup_creation_level));
        }
        let root = forgust_db::namespaces::find(&state.db, ns.root_id()).await?.ok_or(ApiError::NotFound)?;
        Ok((root.project_creation_level, root.subgroup_creation_level))
    };
    let ok = match action {
        GroupAction::Read => {
            level >= GUEST
                || visible_by_visibility(principal, ns.visibility)
                || match principal.direct_user() {
                    Some(u) => forgust_db::authz::has_descendant_access(&state.db, u.id, ns.id).await?,
                    None => false,
                }
        }
        GroupAction::CreateProject => {
            if !ns.is_group() {
                // personal namespace: only its owner (or an administrator, whose level is Owner)
                principal.direct_user().is_some_and(|u| ns.owner_id == Some(u.id)) || level >= OWNER
            } else {
                level >= root_policy().await?.0.max(DEVELOPER)
            }
        }
        GroupAction::CreateSubgroup => ns.is_group() && level >= root_policy().await?.1.max(MAINTAINER),
        GroupAction::ManageMembers => ns.is_group() && level >= MAINTAINER,
        GroupAction::Admin => level >= OWNER,
        GroupAction::Own => level >= OWNER,
    };
    Ok(ok)
}

pub async fn require_group(state: &AppState, principal: &Principal, action: GroupAction, ns: &Namespace) -> ApiResult<()> {
    // the level worked out once, for the action and for the 404/403 choice
    let (level, own) = group_level(state, principal, ns).await?;
    if group_allows(state, principal, action, ns, level).await? {
        if group_bypassed(state, principal, action, ns, own).await? {
            audit_bypass(state, principal, "namespace", ns.id, &format!("{action:?}")).await;
        }
        return Ok(());
    }
    if action != GroupAction::Read && group_allows(state, principal, GroupAction::Read, ns, level).await? {
        return Err(ApiError::forbidden("insufficient permissions"));
    }
    Err(ApiError::NotFound)
}

tokio::task_local! {
    /// An administrator's bypass is audited once an hour, not each time: a request that only
    /// reads ([`read_or_write`]), one of many alike changes ([`one_of_many`]).
    static BYPASS_ONCE_AN_HOUR: bool;
    /// Rights are only asked about, not used: set by [`asking`].
    static ASKING: ();
}

/// Run a check that only tells what the principal could do (a page's `can_edit`, `can_stop`...):
/// an administrator's bypass in it is not audited, as they did nothing with it. Never around the
/// check that lets something happen.
pub async fn asking<F: Future>(check: F) -> F::Output {
    ASKING.scope((), check).await
}

/// A request that only reads, by its method (GET, HEAD, OPTIONS).
pub fn is_read(method: &axum::http::Method) -> bool {
    use axum::http::Method;
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// Run a check for one of many alike changes (each file of an upload): an administrator's bypass in
/// it is audited once an hour, as a read's.
pub async fn one_of_many<F: Future>(check: F) -> F::Output {
    BYPASS_ONCE_AN_HOUR.scope(true, check).await
}

/// Middleware: serve a request knowing whether it only reads. What an administrator only looks
/// at with rights their role lacks is audited once an hour, not on each page load (a page asks
/// again on each event: a mirror's, at each update); what they change, every time.
/// It also keeps the client's address, for the audit log ([`super::request_ip`]).
pub async fn read_or_write(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let from = super::Requester::new(super::ClientIp::of(&state, req.headers(), req.extensions()));
    super::REQUESTER.scope(from, BYPASS_ONCE_AN_HOUR.scope(is_read(req.method()), next.run(req))).await
}

/// A rule beyond [`can_project`]'s (a protected branch, a role a review asks for) that let the
/// principal through: audited when it took an administrator's rights, `enough` saying whether a
/// role would have been. `right`: what they were used for.
pub async fn past_rule(state: &AppState, principal: &Principal, project_id: i64, right: &str, enough: impl Fn(i16) -> bool) {
    let Some(user) = principal.direct_user().filter(|_| principal.is_admin() && ASKING.try_with(|()| ()).is_err()) else { return };
    match forgust_db::authz::project_level(&state.db, user.id, project_id).await {
        Ok(own) if enough(own.unwrap_or(0)) => {}
        // not known: better one row too many
        _ => audit_bypass(state, principal, "project", project_id, right).await,
    }
}

/// [`past_rule`] for one that asks for a role alone.
pub async fn past_role(state: &AppState, principal: &Principal, project_id: i64, right: &str, role: i16) {
    past_rule(state, principal, project_id, right, |own| own >= role).await;
}

/// How long a read with an administrator's rights stands for the same reads after it.
const READ_BYPASS_SECONDS: i64 = 3600;

/// As principal `admin`: what their own role would not have allowed. A read the same
/// administrator made of the same target within the hour is already there; outside a request
/// (a job) it is written every time.
async fn audit_bypass(state: &AppState, principal: &Principal, target_type: &str, target_id: i64, action: &str) {
    if ASKING.try_with(|()| ()).is_ok() {
        return;
    }
    if BYPASS_ONCE_AN_HOUR.try_with(|r| *r).unwrap_or(false)
        && let Some(id) = principal.id()
        && forgust_db::audit::bypassed_lately(&state.db, id, target_type, target_id, action, READ_BYPASS_SECONDS).await.unwrap_or(false)
    {
        return;
    }
    let details = json!({ "action": action });
    crate::services::write_audit(
        state,
        "admin",
        principal.id(),
        "admin_bypass",
        Some((target_type, target_id)),
        details,
        super::request_ip(principal).as_deref(),
    )
    .await;
}

/// Members may grant at most their own level; only owners grant Owner.
pub fn may_grant(granter_level: i16, wanted: i16) -> bool {
    granter_level >= OWNER || (granter_level >= MAINTAINER && wanted <= MAINTAINER)
}
