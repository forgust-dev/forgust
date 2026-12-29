//! Imports from GitLab, GitHub, Gitea and Forgejo (M5, ADR-0018).

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use axum::Json;
use axum::extract::{Path, Query, State};
use forgust_db::imports::{self as idb, Import, ImportPeople, ImportProject, ImportUser};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::authz::{GroupAction, require_group};
use crate::auth::{Principal, SignedIn};
use crate::error::{ApiError, ApiResult};
use crate::import::client::FORM_LIST;
use crate::import::model::{Kind, SourceError, SourceNamespace, SourceProject, Suggested};
use crate::import::{self, ImportJob, Options};
use crate::state::AppState;

const MAX_PROJECTS: usize = 300;
/// People named with an import, which its page asks for every two seconds while it runs.
const FIRST_USERS: i64 = 20;
/// People named when they are asked for.
const MAX_USERS: i64 = 2000;

/// How long a source has to answer with suggestions: past it, the path is typed by hand sooner.
const SUGGEST_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Sources one person asks at once (all their forms): each may hold up to [`FORM_LIST`] in memory.
const ASKS_PER_USER: usize = 4;
/// Sources being asked, per user id (no entry: none): one server's own ([`AppState`]).
#[derive(Default)]
pub struct Asks(Mutex<HashMap<i64, usize>>);

impl Asks {
    /// One of its user's [`ASKS_PER_USER`], until dropped.
    fn start(&self, p: &Principal) -> ApiResult<Asking<'_>> {
        let user = p.direct_user().ok_or(ApiError::Unauthorized)?.id;
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let n = all.entry(user).or_default();
        if *n >= ASKS_PER_USER {
            return Err(ApiError::TooMany("you are already waiting for answers from other servers: try again once they come".into()));
        }
        *n += 1;
        Ok(Asking { asks: self, user })
    }
}

struct Asking<'a> {
    asks: &'a Asks,
    user: i64,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        let mut all = self.asks.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = all.get_mut(&self.user) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.user);
            }
        }
    }
}

fn source_error(e: SourceError) -> ApiError {
    match e {
        SourceError::Refused(m) | SourceError::Other(m) => ApiError::bad(m),
        SourceError::NotFound(m) => ApiError::bad(format!("not found on the source: {m}")),
        SourceError::Transient(m) => ApiError::bad(format!("the source did not answer: {m}")),
    }
}

/// The source behind its checked address, with the token when given.
async fn open(state: &AppState, kind: Kind, url: &str, token: &str) -> ApiResult<Box<dyn import::model::Source>> {
    import::connect(state, kind, url, token, FORM_LIST).await.map_err(source_error)
}

/// The same, refused when it says it is older than the importer supports
/// (asked once per form: connect, lookup and create).
async fn open_checked(state: &AppState, kind: Kind, url: &str, token: &str) -> ApiResult<(Box<dyn import::model::Source>, Option<String>)> {
    let src = open(state, kind, url, token).await?;
    let version = import::check_version(src.as_ref()).await.map_err(source_error)?;
    Ok((src, version.map(|v| format!("{} {}", v.kind.name(), v.raw))))
}

#[derive(Serialize, ToSchema)]
pub struct SourceInfo {
    pub id: Kind,
    pub name: &'static str,
    /// The public instance the form starts with.
    pub default_url: &'static str,
    /// The oldest self-hosted version imports work with (`17.0`).
    pub minimum_version: String,
    /// What the access token needs.
    pub token_scopes: &'static str,
}

/// The forges projects can be imported from, and the versions they need.
#[utoipa::path(get, path = "/api/v1/imports/sources", responses((status = 200, body = [SourceInfo])), tag = "imports")]
pub async fn sources(SignedIn(_, _p): SignedIn) -> Json<Vec<SourceInfo>> {
    Json(
        Kind::ALL
            .into_iter()
            .map(|k| SourceInfo {
                id: k,
                name: k.name(),
                default_url: k.default_url(),
                minimum_version: format!("{}.{}", k.minimum().major, k.minimum().minor),
                token_scopes: import::token_scopes(k),
            })
            .collect(),
    )
}

#[derive(Deserialize, ToSchema)]
pub struct ConnectBody {
    pub source: Kind,
    /// The forge's address, e.g. https://gitlab.example.com.
    pub url: String,
    /// Optional for public projects.
    #[serde(default)]
    pub token: String,
}

#[derive(Serialize, ToSchema)]
pub struct Connected {
    /// The token's user on the source (empty without a token).
    pub username: String,
    pub name: String,
    /// What the server says it runs (`Forgejo 9.0.1`), when it says.
    pub version: Option<String>,
    /// Where the token's user has projects: their own, then their groups or
    /// organizations (none without a token).
    pub namespaces: Vec<SourceNamespace>,
}

/// Check the address and token, and say where projects can be listed from.
#[utoipa::path(post, path = "/api/v1/imports/connect", request_body = ConnectBody, responses((status = 200, body = Connected)), tag = "imports")]
pub async fn connect(State(state): State<AppState>, SignedIn(_, p): SignedIn, Json(req): Json<ConnectBody>) -> ApiResult<Json<Connected>> {
    let _asking = state.import_asks.start(&p)?;
    let (src, version) = open_checked(&state, req.source, &req.url, &req.token).await?;
    if req.token.trim().is_empty() {
        // anonymous: public projects of a user or group named by hand
        return Ok(Json(Connected { username: String::new(), name: String::new(), version, namespaces: Vec::new() }));
    }
    let (me, groups) = tokio::try_join!(src.whoami(), src.groups()).map_err(source_error)?;
    let mut namespaces = vec![SourceNamespace { kind: "user".into(), path: me.username.clone(), name: me.name.clone() }];
    namespaces.extend(groups);
    Ok(Json(Connected { username: me.username, name: me.name, version, namespaces }))
}

#[derive(Deserialize, ToSchema)]
pub struct ProjectsBody {
    pub source: Kind,
    pub url: String,
    #[serde(default)]
    pub token: String,
    /// A user, group or organization; empty: every project the token can read.
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub search: String,
}

/// The projects of a user, group or organization on the source (bulk imports).
#[utoipa::path(post, path = "/api/v1/imports/projects", request_body = ProjectsBody, responses((status = 200, body = [SourceProject])), tag = "imports")]
pub async fn projects(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Json(req): Json<ProjectsBody>,
) -> ApiResult<Json<Vec<SourceProject>>> {
    let _asking = state.import_asks.start(&p)?;
    if req.token.trim().is_empty() && req.owner.trim().is_empty() {
        return Err(ApiError::bad("without a token, name the user or group to list"));
    }
    let src = open(&state, req.source, &req.url, &req.token).await?;
    match src.list_projects(&req.owner, &req.search).await {
        Err(SourceError::NotFound(_)) => Err(ApiError::bad(format!("`{}` was not found on the source", req.owner.trim()))),
        r => Ok(Json(r.map_err(source_error)?)),
    }
}

#[derive(Deserialize, ToSchema)]
pub struct LookupBody {
    pub source: Kind,
    pub url: String,
    #[serde(default)]
    pub token: String,
    /// `group/project`, `owner/repo`, or the project's URL.
    pub path: String,
}

/// One project by path or URL (single imports, and public projects the token
/// is not a member of).
#[utoipa::path(post, path = "/api/v1/imports/lookup", request_body = LookupBody, responses((status = 200, body = SourceProject)), tag = "imports")]
pub async fn lookup(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Json(req): Json<LookupBody>,
) -> ApiResult<Json<SourceProject>> {
    let _asking = state.import_asks.start(&p)?;
    let path = import::project_path(req.source, &req.url, &req.path)
        .ok_or_else(|| ApiError::bad("give a path like owner/project, or the project's URL on this forge"))?;
    let (src, _) = open_checked(&state, req.source, &req.url, &req.token).await?;
    match src.project(&path).await {
        Ok(p) => Ok(Json(p)),
        Err(SourceError::NotFound(_)) => Err(ApiError::bad(format!("`{path}` was not found, or is private and the token cannot read it"))),
        Err(e) => Err(source_error(e)),
    }
}

#[derive(Serialize, ToSchema)]
pub struct SuggestedProject {
    pub full_path: String,
    pub description: String,
    /// private / internal / public
    pub visibility: String,
}

#[derive(Serialize, ToSchema)]
pub struct Suggestions {
    pub projects: Vec<SuggestedProject>,
    /// The source has others: asking with more of the name finds them.
    pub more: bool,
}

/// Projects of the source for what is typed so far (`path`): an owner's once it says `owner/` (100
/// at most, to narrow while typing), those of that name after it (10), or by words (10); nothing
/// typed, the token's own. Never waits: a source that refuses, has reached its limit or is slow
/// suggests nothing.
#[utoipa::path(post, path = "/api/v1/imports/suggest", request_body = LookupBody, responses((status = 200, body = Suggestions)), tag = "imports")]
pub async fn suggest(State(state): State<AppState>, SignedIn(_, p): SignedIn, Json(req): Json<LookupBody>) -> Json<Suggestions> {
    let ask = async {
        let _asking = state.import_asks.start(&p).ok()?;
        let typed = import::typed(req.source, &req.path, !req.token.trim().is_empty())?;
        let src = import::connect(&state, req.source, &req.url, &req.token, FORM_LIST).await.ok()?;
        src.suggest(typed).await.inspect_err(|e| tracing::debug!(error = %e, "import: nothing to suggest")).ok()
    };
    let (projects, more): Suggested = tokio::time::timeout(SUGGEST_WAIT, ask).await.ok().flatten().unwrap_or_default();
    let projects = projects
        .into_iter()
        .map(|p| SuggestedProject { full_path: p.full_path, description: p.description, visibility: p.visibility })
        .collect();
    Json(Suggestions { projects, more })
}

#[derive(Deserialize, ToSchema)]
pub struct ImportProjectBody {
    pub source_id: String,
    pub source_path: String,
    /// Path under the target group; `sub/project` creates the subgroup.
    pub target_path: String,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateImportBody {
    pub source: Kind,
    pub url: String,
    /// Optional for public projects.
    #[serde(default)]
    pub token: String,
    pub target_namespace_id: i64,
    pub projects: Vec<ImportProjectBody>,
    #[serde(default)]
    pub options: Option<Options>,
}

#[derive(Serialize, ToSchema)]
pub struct ImportDetail {
    #[serde(flatten)]
    pub import: Import,
    pub projects: Vec<ImportProject>,
    /// How many of the source's people were seen so far, and have an account here.
    pub people: ImportPeople,
    /// The first 20 matched to an account here, by username (`/imports/{id}/users` has the others).
    pub users: Vec<ImportUser>,
}

async fn detail(state: &AppState, import: Import) -> ApiResult<ImportDetail> {
    let projects = idb::projects(&state.db, import.id).await?;
    let people = idb::people(&state.db, import.id).await?;
    let users = idb::users(&state.db, import.id, true, FIRST_USERS).await?;
    Ok(ImportDetail { import, projects, people, users })
}

fn check_target_path(p: &str) -> ApiResult<()> {
    let segs: Vec<&str> = p.split('/').collect();
    if segs.is_empty() || segs.len() > 10 {
        return Err(ApiError::bad(format!("bad target path `{p}`")));
    }
    for s in segs {
        crate::services::paths::validate_segment(s)?;
    }
    Ok(())
}

/// Start an import: it plans every project first (a dry run), then waits for `start`.
#[utoipa::path(post, path = "/api/v1/imports", request_body = CreateImportBody, responses((status = 200, body = ImportDetail)), tag = "imports")]
pub async fn create(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Json(req): Json<CreateImportBody>,
) -> ApiResult<Json<ImportDetail>> {
    let user = p0.direct_user().ok_or(ApiError::Unauthorized)?.clone();
    let source = req.source;
    if req.projects.is_empty() || req.projects.len() > MAX_PROJECTS {
        return Err(ApiError::bad(format!("choose between 1 and {MAX_PROJECTS} projects")));
    }
    let ns = forgust_db::namespaces::find(&state.db, req.target_namespace_id).await?.ok_or(ApiError::NotFound)?;
    require_group(&state, &p0, GroupAction::CreateProject, &ns).await?;
    let mut seen = HashSet::new();
    for p in &req.projects {
        check_target_path(&p.target_path)?;
        if !seen.insert(p.target_path.to_lowercase()) {
            return Err(ApiError::bad(format!("two projects would land on `{}`", p.target_path)));
        }
    }
    // check the address, version and token now rather than in the background
    let _asking = state.import_asks.start(&p0)?;
    let (src, _) = open_checked(&state, source, &req.url, &req.token).await?;
    if !req.token.trim().is_empty() {
        src.whoami().await.map_err(source_error)?;
    }
    let base_url = url::Url::parse(req.url.trim()).map_err(|_| ApiError::bad("invalid URL"))?;
    let sealed = state.secrets.encrypt(req.token.trim().as_bytes()).map_err(ApiError::Internal)?;
    let options = serde_json::to_value(req.options.unwrap_or_default()).unwrap_or_default();

    let mut tx = state.db.begin().await?;
    let id = idb::insert(
        &mut *tx,
        idb::NewImport {
            user_id: user.id,
            source: source.as_str(),
            base_url: base_url.as_str().trim_end_matches('/'),
            token_enc: &sealed,
            target_namespace_id: ns.id,
            options: &options,
        },
    )
    .await?;
    for p in &req.projects {
        let row = idb::add_project(&mut *tx, id, &p.source_id, &p.source_path, p.target_path.trim_matches('/')).await?;
        state.jobs.enqueue(&mut tx, ImportJob { import_project_id: row, plan: true }.request(id)).await.map_err(ApiError::Internal)?;
    }
    tx.commit().await?;
    crate::services::audit(
        &state,
        &p0,
        "import_started",
        Some(("namespace", ns.id)),
        serde_json::json!({ "import": id, "source": source.as_str(), "url": base_url.as_str(), "projects": req.projects.len() }),
        None,
    )
    .await;
    let import = idb::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(detail(&state, import).await?))
}

/// The caller's last 50 imports, newest first.
#[utoipa::path(get, path = "/api/v1/imports", responses((status = 200, body = [Import])), tag = "imports")]
pub async fn list(State(state): State<AppState>, SignedIn(_, p0): SignedIn) -> ApiResult<Json<Vec<Import>>> {
    let user = p0.direct_user().ok_or(ApiError::Unauthorized)?;
    Ok(Json(idb::list_for_user(&state.db, user.id, 50).await?))
}

async fn mine(state: &AppState, p0: &Principal, id: i64) -> ApiResult<Import> {
    let user = p0.direct_user().ok_or(ApiError::Unauthorized)?;
    let import = idb::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    if import.user_id != user.id && !p0.is_admin() {
        return Err(ApiError::NotFound);
    }
    Ok(import)
}

/// One import with its projects and how many people it matched here (its creator or an administrator).
#[utoipa::path(get, path = "/api/v1/imports/{id}", responses((status = 200, body = ImportDetail)), tag = "imports")]
pub async fn show(State(state): State<AppState>, SignedIn(_, p0): SignedIn, Path(id): Path<i64>) -> ApiResult<Json<ImportDetail>> {
    let import = mine(&state, &p0, id).await?;
    Ok(Json(detail(&state, import).await?))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UsersQuery {
    /// Those matched to an account here, or the others.
    pub matched: bool,
}

/// The source's people an import has seen so far, matched to an account here or not, by username (2000 at most).
#[utoipa::path(get, path = "/api/v1/imports/{id}/users", params(UsersQuery), responses((status = 200, body = [ImportUser])), tag = "imports")]
pub async fn users(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path(id): Path<i64>,
    Query(q): Query<UsersQuery>,
) -> ApiResult<Json<Vec<ImportUser>>> {
    let import = mine(&state, &p0, id).await?;
    Ok(Json(idb::users(&state.db, import.id, q.matched, MAX_USERS).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct StartBody {
    /// Import rows to skip (by id); the others are imported.
    #[serde(default)]
    pub skip: Vec<i64>,
    /// Target paths changed after the dry run (row id → path).
    #[serde(default)]
    pub paths: std::collections::HashMap<String, String>,
}

/// Refuse target paths that are taken here (projects not created yet).
async fn check_free(state: &AppState, import: &Import, rows: &[(ImportProject, String)]) -> ApiResult<()> {
    for (row, path) in rows {
        let full = format!("{}/{}", import.target_path, path.trim_matches('/'));
        if row.project_id.is_none() && forgust_db::routes::path_taken(&state.db, &full).await? {
            return Err(ApiError::conflict(format!("`{full}` is already taken: change its path or skip it")));
        }
    }
    Ok(())
}

/// After the dry run: import the projects for real.
#[utoipa::path(post, path = "/api/v1/imports/{id}/start", request_body = StartBody, responses((status = 200, body = ImportDetail)), tag = "imports")]
pub async fn start(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path(id): Path<i64>,
    Json(req): Json<StartBody>,
) -> ApiResult<Json<ImportDetail>> {
    let import = mine(&state, &p0, id).await?;
    if import.status != "planned" {
        return Err(ApiError::conflict(format!("the import is {}, not waiting to start", import.status)));
    }
    let rows = idb::projects(&state.db, id).await?;
    let mut chosen = Vec::new();
    for row in rows.iter().filter(|r| !req.skip.contains(&r.id)) {
        let path = req.paths.get(&row.id.to_string()).cloned().unwrap_or_else(|| row.target_path.clone());
        check_target_path(&path)?;
        chosen.push((row.clone(), path));
    }
    check_free(&state, &import, &chosen).await?;
    let mut tx = state.db.begin().await?;
    let mut any = false;
    for row in rows {
        if req.skip.contains(&row.id) {
            idb::set_project_status(&mut *tx, row.id, "skipped", None).await?;
            continue;
        }
        if let Some(path) = req.paths.get(&row.id.to_string()) {
            idb::set_target_path(&mut *tx, row.id, path.trim_matches('/')).await?;
        }
        idb::set_project_status(&mut *tx, row.id, "pending", None).await?;
        state.jobs.enqueue(&mut tx, ImportJob { import_project_id: row.id, plan: false }.request(id)).await.map_err(ApiError::Internal)?;
        any = true;
    }
    idb::set_status(&mut *tx, id, if any { "running" } else { "canceled" }).await?;
    tx.commit().await?;
    let import = idb::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(detail(&state, import).await?))
}

/// Stop: projects not started are canceled and the token is erased.
#[utoipa::path(post, path = "/api/v1/imports/{id}/cancel", responses((status = 200, body = ImportDetail)), tag = "imports")]
pub async fn cancel(State(state): State<AppState>, SignedIn(_, p0): SignedIn, Path(id): Path<i64>) -> ApiResult<Json<ImportDetail>> {
    let import = mine(&state, &p0, id).await?;
    if matches!(import.status.as_str(), "finished" | "failed" | "canceled") {
        return Err(ApiError::conflict("the import has already ended"));
    }
    let mut tx = state.db.begin().await?;
    for row in idb::projects(&mut *tx, id).await? {
        if matches!(row.status.as_str(), "pending" | "planning" | "planned" | "running") {
            idb::set_project_status(&mut *tx, row.id, "canceled", None).await?;
        }
    }
    idb::set_status(&mut *tx, id, "canceled").await?;
    tx.commit().await?;
    let import = idb::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(detail(&state, import).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct RetryBody {
    /// Needed again once the import has ended (its token was erased).
    pub token: Option<String>,
    /// New target paths for failed projects not created yet (row id → path).
    #[serde(default)]
    pub paths: std::collections::HashMap<String, String>,
}

/// Run the failed projects again, once the import has started; what they imported already is skipped.
#[utoipa::path(post, path = "/api/v1/imports/{id}/retry", request_body = RetryBody, responses((status = 200, body = ImportDetail)), tag = "imports")]
pub async fn retry(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path(id): Path<i64>,
    Json(req): Json<RetryBody>,
) -> ApiResult<Json<ImportDetail>> {
    let import = mine(&state, &p0, id).await?;
    // run on their own, they would leave the others planned and the import running for good
    if matches!(import.status.as_str(), "planning" | "planned") {
        return Err(ApiError::conflict("the import has not started yet: starting it tries its failed projects again"));
    }
    // rights are checked again: they may have changed since the import began
    let ns = forgust_db::namespaces::find(&state.db, import.target_namespace_id).await?.ok_or(ApiError::NotFound)?;
    require_group(&state, &p0, GroupAction::CreateProject, &ns).await?;
    let rows: Vec<ImportProject> = idb::projects(&state.db, id).await?.into_iter().filter(|r| r.status == "failed").collect();
    if rows.is_empty() {
        return Err(ApiError::bad("no project failed"));
    }
    let mut chosen = Vec::new();
    for row in &rows {
        let path = match req.paths.get(&row.id.to_string()) {
            Some(p) if row.project_id.is_none() => p.clone(),
            _ => row.target_path.clone(),
        };
        check_target_path(&path)?;
        chosen.push((row.clone(), path));
    }
    check_free(&state, &import, &chosen).await?;
    // without a new token: the stored one, or none (public projects)
    let token = match (req.token.as_deref().map(str::trim).filter(|t| !t.is_empty()), import.has_token) {
        (Some(t), _) => Some(t.to_string()),
        (None, true) => None,
        (None, false) => Some(String::new()),
    };
    if let Some(t) = token.as_ref().filter(|t| !t.is_empty()) {
        let kind = Kind::parse(&import.source).ok_or(ApiError::NotFound)?;
        let src = open(&state, kind, &import.base_url, t).await?;
        src.whoami().await.map_err(source_error)?;
    }
    let mut tx = state.db.begin().await?;
    if let Some(t) = &token {
        let sealed = state.secrets.encrypt(t.as_bytes()).map_err(ApiError::Internal)?;
        idb::set_token(&mut *tx, id, &sealed).await?;
    }
    for (row, path) in &chosen {
        if *path != row.target_path {
            idb::set_target_path(&mut *tx, row.id, path.trim_matches('/')).await?;
        }
        idb::set_project_status(&mut *tx, row.id, "pending", None).await?;
        state.jobs.enqueue(&mut tx, ImportJob { import_project_id: row.id, plan: false }.request(id)).await.map_err(ApiError::Internal)?;
    }
    idb::set_status(&mut *tx, id, "running").await?;
    tx.commit().await?;
    let import = idb::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(detail(&state, import).await?))
}
