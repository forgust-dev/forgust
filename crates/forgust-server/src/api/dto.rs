//! API response shapes.

use chrono::{DateTime, Utc};
use forgust_db::namespaces::Namespace;
use forgust_db::projects::Project;
use forgust_db::users::User;
use forgust_db::{access, visibility};
use serde::Serialize;
use utoipa::ToSchema;

use crate::config::Config;

#[derive(Serialize, ToSchema)]
pub struct Resolved {
    /// `project`, `group` or `user`
    pub kind: String,
    pub id: i64,
    pub full_path: String,
    pub redirected: bool,
    /// A project itself, as `/projects/{id}` has it: with `detail`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Box<ProjectDetail>>,
    /// What `code` names in it, as `/repository/resolve` has it: left out when there is no such ref, or
    /// when its code may not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<super::repo::RefResolved>,
}

#[derive(Serialize, ToSchema)]
pub struct UserDto {
    pub id: i64,
    pub username: String,
    pub name: String,
    pub email: Option<String>,
    pub user_type: String,
    /// Only to the user themselves and to admins (who to aim at).
    pub is_admin: Option<bool>,
    /// `active` or `blocked`; only to the user themselves and to admins.
    pub state: Option<String>,
    /// Only to the user themselves and to admins (it tells who is easiest to attack).
    pub two_factor_enabled: Option<bool>,
    /// Of the second factors, an authenticator app (the others: security keys).
    pub totp_enabled: Option<bool>,
    pub namespace_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    /// Shown with the email: whether it is confirmed, and a new address
    /// waiting for its confirmation link.
    pub email_verified: Option<bool>,
    pub unconfirmed_email: Option<String>,
    /// The avatar's URL (versioned), when it has one.
    pub avatar_url: Option<String>,
}

impl UserDto {
    /// Emails and account security are only shown to the user themselves and to admins.
    pub fn from(u: &User, show_email: bool) -> Self {
        UserDto {
            id: u.id,
            username: u.username.clone(),
            name: u.name.clone(),
            email: show_email.then(|| u.email.clone()),
            user_type: u.user_type.clone(),
            is_admin: show_email.then_some(u.is_admin),
            state: show_email.then(|| u.state.clone()),
            two_factor_enabled: show_email.then_some(u.two_factor()),
            totp_enabled: show_email.then_some(u.totp_enabled),
            namespace_id: u.namespace_id,
            created_at: u.created_at,
            email_verified: show_email.then(|| u.email_verified()),
            unconfirmed_email: if show_email { u.unconfirmed_email.clone() } else { None },
            avatar_url: u.avatar_at.map(|at| format!("/api/v1/users/{}/avatar?v={}", u.username, at.timestamp())),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct GroupDto {
    pub id: i64,
    /// `group` or `user`
    pub kind: String,
    pub name: String,
    pub path: String,
    pub full_path: String,
    pub parent_id: Option<i64>,
    pub visibility: String,
    pub description: String,
    pub depth: usize,
    pub is_org: bool,
    pub web_url: String,
    pub created_at: DateTime<Utc>,
    /// The avatar's URL (versioned), when it has one.
    pub avatar_url: Option<String>,
}

impl GroupDto {
    pub fn from(n: &Namespace, cfg: &Config) -> Self {
        GroupDto {
            id: n.id,
            kind: n.kind.clone(),
            name: n.name.clone(),
            path: n.path.clone(),
            full_path: n.full_path.clone(),
            parent_id: n.parent_id,
            visibility: visibility::name(n.visibility).into(),
            description: n.description.clone(),
            depth: n.depth(),
            is_org: n.is_group() && n.parent_id.is_none(),
            web_url: cfg.web_url(&n.full_path),
            created_at: n.created_at,
            avatar_url: n.avatar_at.map(|at| format!("/api/v1/groups/{}/avatar?v={}", n.id, at.timestamp())),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct OrgPolicyDto {
    pub max_visibility: Option<String>,
    pub require_two_factor: bool,
    pub project_creation_level: String,
    pub subgroup_creation_level: String,
}

#[derive(Serialize, ToSchema)]
pub struct Breadcrumb {
    pub id: i64,
    pub name: String,
    pub full_path: String,
    /// `group`, or `user`: a person's own space.
    pub kind: String,
}

impl From<&Namespace> for Breadcrumb {
    fn from(n: &Namespace) -> Self {
        Breadcrumb { id: n.id, name: n.name.clone(), full_path: n.full_path.clone(), kind: n.kind.clone() }
    }
}

#[derive(Serialize, ToSchema)]
pub struct GroupDetail {
    #[serde(flatten)]
    pub group: GroupDto,
    /// Present on orgs (top-level groups).
    pub policy: Option<OrgPolicyDto>,
    pub ancestors: Vec<Breadcrumb>,
    /// The viewer's effective role (`none` when not a member).
    pub access_level: String,
    pub can_create_project: bool,
    pub can_create_subgroup: bool,
    pub can_admin: bool,
    /// Where the images of its projects are, `image` being what each starts with; none while the registry is off.
    pub registry: Option<RegistryAddress>,
    /// Where its projects' packages are, `PROJECT` standing for one; none while the package registry is off.
    pub packages: Option<PackageAddresses>,
}

/// Where a project's images are pushed and pulled.
#[derive(Serialize, ToSchema)]
pub struct RegistryAddress {
    /// `CI_REGISTRY`: what `docker login` takes.
    pub host: String,
    /// `CI_REGISTRY_IMAGE`.
    pub image: String,
}

/// Where a project's packages are published and installed.
#[derive(Serialize, ToSchema)]
pub struct PackageAddresses {
    pub python: PythonIndex,
}

#[derive(Clone, Serialize, ToSchema)]
pub struct PythonIndex {
    /// Where twine and uv publish.
    pub publish: String,
    /// The index pip and uv install from.
    pub index: String,
    /// What uv is told to call it: a file may name several.
    pub index_name: String,
}

/// The URL of a project's avatar, versioned by when it was set; none without one.
pub fn project_avatar(id: i64, avatar_at: Option<DateTime<Utc>>) -> Option<String> {
    avatar_at.map(|at| format!("/api/v1/projects/{id}/avatar?v={}", at.timestamp()))
}

#[derive(Serialize, ToSchema)]
pub struct ProjectDto {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub full_path: String,
    pub namespace_id: i64,
    pub description: String,
    pub visibility: String,
    pub default_branch: Option<String>,
    pub ref_format: String,
    /// `sha1` or `sha256`.
    pub object_format: String,
    pub http_url: String,
    pub ssh_url: String,
    pub web_url: String,
    pub created_at: DateTime<Utc>,
    pub last_activity_at: DateTime<Utc>,
    /// The avatar's URL (versioned), when it has one.
    pub avatar_url: Option<String>,
    /// Read-only since then (its Owner can unarchive it).
    pub archived: bool,
    pub archived_at: Option<DateTime<Utc>>,
    /// How many people starred it.
    pub star_count: i64,
}

impl ProjectDto {
    /// The project, with how many people starred it ([`ProjectDto::with_stars`] and
    /// [`ProjectDto::list`] count them).
    pub fn from(p: &Project, cfg: &Config, star_count: i64) -> Self {
        ProjectDto {
            id: p.id,
            name: p.name.clone(),
            path: p.path.clone(),
            full_path: p.full_path.clone(),
            namespace_id: p.namespace_id,
            description: p.description.clone(),
            visibility: visibility::name(p.visibility).into(),
            default_branch: p.default_branch.clone(),
            ref_format: p.ref_format.clone(),
            object_format: p.object_format.clone(),
            http_url: cfg.http_clone_url(&p.full_path),
            ssh_url: cfg.ssh_clone_url(&p.full_path),
            web_url: cfg.web_url(&p.full_path),
            created_at: p.created_at,
            last_activity_at: p.last_activity_at,
            avatar_url: project_avatar(p.id, p.avatar_at),
            archived: p.archived(),
            archived_at: p.archived_at,
            star_count,
        }
    }

    /// The project with its stars counted.
    pub async fn with_stars(db: &sqlx::PgPool, p: &Project, cfg: &Config) -> forgust_db::Result<Self> {
        Ok(ProjectDto::from(p, cfg, forgust_db::stars::count(db, p.id).await?))
    }

    /// Projects of a list, their stars counted in one query.
    pub async fn list<'a>(
        db: &sqlx::PgPool,
        projects: impl IntoIterator<Item = &'a Project>,
        cfg: &Config,
    ) -> forgust_db::Result<Vec<Self>> {
        let projects: Vec<&Project> = projects.into_iter().collect();
        let ids: Vec<i64> = projects.iter().map(|p| p.id).collect();
        let stars = forgust_db::stars::counts(db, &ids).await?;
        Ok(projects.into_iter().map(|p| ProjectDto::from(p, cfg, stars.get(&p.id).copied().unwrap_or(0))).collect())
    }
}

#[derive(Serialize, ToSchema)]
pub struct ProjectDetail {
    #[serde(flatten)]
    pub project: ProjectDto,
    pub ancestors: Vec<Breadcrumb>,
    pub access_level: String,
    pub can_read_code: bool,
    pub can_push: bool,
    /// May change the repository's branches, tags and files here: `can_push`,
    /// unless the repository is a pull mirror.
    pub can_write_repository: bool,
    pub can_admin: bool,
    pub can_own: bool,
    pub empty_repo: bool,
    /// Older paths that still redirect here.
    pub redirects: Vec<String>,
    /// Its storage quota, or its namespace's, is 80 % or 100 % full (for those
    /// who can push).
    pub storage_warning: Option<forgust_db::quotas::Warning>,
    /// The repository is a pull mirror of this address: its branches and tags
    /// come from there, and are read-only here.
    pub pull_mirror: Option<String>,
    /// The viewer starred it (never for someone signed out or a token).
    pub starred: bool,
    /// Where its images are; none while the registry is off.
    pub registry: Option<RegistryAddress>,
    /// Where its packages are; none while the package registry is off.
    pub packages: Option<PackageAddresses>,
    /// What its registries hold: nothing for who can't read its code.
    pub registry_parts: Vec<forgust_db::registry::RegistryPart>,
    /// The formats it has packages of (`pypi`): nothing for who can't install them.
    pub package_formats: Vec<&'static str>,
}

/// A quota and what it holds.
#[derive(Serialize, ToSchema)]
pub struct QuotaUse {
    /// The project, or the top-level group or personal namespace (its path).
    pub name: String,
    pub used: i64,
    pub quota: i64,
}

/// What a project keeps, against its quotas.
#[derive(Serialize, ToSchema)]
pub struct ProjectStorageUse {
    #[serde(flatten)]
    pub kinds: forgust_db::releases::StorageUse,
    pub repository_bytes: i64,
    pub total_bytes: i64,
    /// The project's own quota.
    pub quota: Option<QuotaUse>,
    /// Its top-level namespace's (shared by all its projects).
    pub namespace: Option<QuotaUse>,
}

/// What a top-level group keeps, against its quota.
#[derive(Serialize, ToSchema)]
pub struct GroupStorageUse {
    /// The top-level group this counts for (a subgroup shows its organization's).
    pub namespace: String,
    pub used: i64,
    pub quota: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct MemberDto {
    pub user_id: i64,
    pub username: String,
    pub name: String,
    pub user_type: String,
    pub access_level: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// A member a project or group gets from a group above it: their role there, and that group.
#[derive(Serialize, ToSchema)]
pub struct InheritedMemberDto {
    #[serde(flatten)]
    pub member: MemberDto,
    /// The group above that gives them this role (their highest).
    pub from_group: InheritedFrom,
}

#[derive(Serialize, ToSchema)]
pub struct InheritedFrom {
    pub id: i64,
    pub name: String,
    pub full_path: String,
}

impl From<forgust_db::members::Member> for MemberDto {
    fn from(m: forgust_db::members::Member) -> Self {
        MemberDto {
            user_id: m.user_id,
            username: m.username,
            name: m.name,
            user_type: m.user_type,
            access_level: access::name(m.access_level).into(),
            expires_at: m.expires_at,
            created_at: m.created_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct ShareDto {
    pub group_id: i64,
    pub group_full_path: String,
    pub max_access_level: String,
    pub expires_at: Option<DateTime<Utc>>,
}

impl From<forgust_db::links::ShareLink> for ShareDto {
    fn from(l: forgust_db::links::ShareLink) -> Self {
        ShareDto {
            group_id: l.group_id,
            group_full_path: l.group_full_path,
            max_access_level: access::name(l.max_access_level).into(),
            expires_at: l.expires_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct ProtectedBranchDto {
    pub id: i64,
    pub name: String,
    pub push_access_level: String,
    pub merge_access_level: String,
    pub allow_force_push: bool,
    pub allow_deploy_keys: bool,
    /// Merge requests need the approval of the changed files' code owners.
    pub code_owner_approval_required: bool,
}

pub fn push_level_name(l: i16) -> &'static str {
    if l == 0 { "no_one" } else { access::name(l) }
}

impl From<forgust_db::protected_branches::ProtectedBranch> for ProtectedBranchDto {
    fn from(b: forgust_db::protected_branches::ProtectedBranch) -> Self {
        ProtectedBranchDto {
            id: b.id,
            name: b.name,
            push_access_level: push_level_name(b.push_access_level).into(),
            merge_access_level: push_level_name(b.merge_access_level).into(),
            allow_force_push: b.allow_force_push,
            allow_deploy_keys: b.allow_deploy_keys,
            code_owner_approval_required: b.code_owner_approval_required,
        }
    }
}

/// A token's secret is shown once, at creation.
#[derive(Serialize, ToSchema)]
pub struct NewToken {
    pub id: i64,
    pub token: String,
    pub username: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct AccessTokenDto {
    /// The bot user behind the token.
    pub bot_user_id: i64,
    pub bot_username: String,
    pub name: String,
    pub access_level: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    /// Whether `expires_at` has passed, by the server's clock.
    pub expired: bool,
    pub revoked: bool,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    /// Until when the secret before the last rotation still works.
    pub previous_expires_at: Option<DateTime<Utc>>,
    /// When the secret it has now was last used; `last_used_at` counts the one before the last rotation
    /// too. None until then, and for a use from before Forgust noted it.
    pub secret_used_at: Option<DateTime<Utc>>,
}
