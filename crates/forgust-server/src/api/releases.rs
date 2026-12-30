//! Releases and project uploads (M7).

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use forgust_db::projects::Project;
use forgust_db::releases::{Out, Release, ReleaseLink};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::graph::{GraphChange, GraphEnvironment, first_two};
use super::repo::TAGS;
use super::{Paging, project_for};
use crate::auth::authz::ProjectAction;
use crate::auth::{ClientIp, JobOrViewer, Principal, SignedIn, Viewer, heavy_read_allowed};
use crate::error::{ApiError, ApiResult};
use crate::services::graph::Branch;
use crate::services::releases::{self as svc, NewLink, NewRelease, ReleaseChange};
use crate::services::uploads::{self, Uploaded};
use crate::services::versions::{Tagged, Versions};
use crate::state::AppState;

#[derive(Serialize, ToSchema)]
pub struct CommitBrief {
    pub id: String,
    pub short_id: String,
    pub title: String,
}

#[derive(Serialize, ToSchema)]
pub struct LinkDto {
    #[serde(flatten)]
    pub link: ReleaseLink,
    /// The link's URL, absolute.
    pub href: String,
    /// `/-/releases/<tag>/downloads/<path>`, when it has a path.
    pub direct_asset_url: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct Source {
    pub format: String,
    pub url: String,
}

#[derive(Serialize, ToSchema)]
pub struct ReleaseDto {
    #[serde(flatten)]
    pub release: Release,
    pub description_html: String,
    /// The tagged commit (none when the tag is gone).
    pub commit: Option<CommitBrief>,
    pub links: Vec<LinkDto>,
    pub sources: Vec<Source>,
    /// Released in the future.
    pub upcoming_release: bool,
    /// The viewer may change and delete it (a protected tag's: as its rule says who may create the tag).
    pub can_change: bool,
    /// The project's last release: by the numbers of their tags, when these are versions, else by their dates.
    pub latest: bool,
    /// With `details`: what it has that the release before it has not. None for a tag that is no version or is gone, and for
    /// those who do not read the code.
    pub brought: Option<ReleaseBrought>,
    /// With `details`: the environments that run its commit, for those who read the code.
    pub environments: Vec<GraphEnvironment>,
}

/// What a release has that the one before it has not.
#[derive(Serialize, ToSchema)]
pub struct ReleaseBrought {
    /// The tag of the release it comes after, by their numbers. None for the first one.
    pub since: Option<String>,
    /// The commits it has and `since` has not (20,000 at most), a merge being one: as comparing the two counts them.
    pub commits: usize,
    /// How many breaking changes are among them: a merge request is one.
    pub breaking: usize,
    /// The first two of its changes: what breaks, then what is new, then what is repaired.
    pub changes: Vec<GraphChange>,
}

/// A release, by what names it.
#[derive(Serialize, ToSchema)]
pub struct ReleaseName {
    pub tag_name: String,
    pub name: String,
}

/// A release, and those right before and after it in the list.
#[derive(Serialize, ToSchema)]
pub struct ReleaseDetail {
    #[serde(flatten)]
    pub release: ReleaseDto,
    pub older: Option<ReleaseName>,
    pub newer: Option<ReleaseName>,
}

/// The releases read to know which one is the last, and which one comes before another: the newest ones.
const RELEASES: i64 = 5000;

pub fn link_dto(state: &AppState, p: &Project, tag: &str, l: ReleaseLink) -> LinkDto {
    let direct_asset_url = l.direct_asset_path.as_ref().map(|path| format!("{}/downloads{path}", svc::web_url(state, p, tag)));
    LinkDto { href: svc::absolute_url(state, &l.url), direct_asset_url, link: l }
}

/// The tag of the project's last release, among those that are out, the newest first.
fn latest(out: &[Out]) -> Option<String> {
    let tags: Vec<Tagged> =
        out.iter().map(|r| Tagged { name: r.tag_name.clone(), commit: r.tag_name.clone(), at: r.released_at.timestamp() }).collect();
    Versions::of(&tags).newest().map(|t| t.name.clone()).or_else(|| Some(out.first()?.tag_name.clone()))
}

/// What each of these releases (its tag and the commit tagged) brought since the one before it, by its tag.
async fn brought(state: &AppState, p: &Project, released: Vec<Tagged>, of: &[(&str, &str)]) -> HashMap<String, ReleaseBrought> {
    let versions = Versions::of(&released);
    let (first, after): (Vec<_>, Vec<_>) = of
        .iter()
        .filter(|(tag, _)| versions.get(tag).is_some())
        .map(|(tag, commit)| (*tag, *commit, versions.before(tag)))
        .partition(|r| r.2.is_none());
    let read = async {
        let (name, head) = super::repo::commit_of(state, p, None).await?;
        let steps: Vec<(&str, &str)> =
            after.iter().filter_map(|(_, commit, before)| Some((*commit, before.as_ref()?.commit.as_str()))).collect();
        Branch { state, project: p.id, name: &name, head: &head }.steps(&steps).await
    };
    let steps = read.await.unwrap_or_else(|e| {
        tracing::warn!(project_id = p.id, error = ?e, "what the releases brought is not read");
        Vec::new()
    });
    let after = after.iter().zip(steps).filter_map(|((tag, _, before), found)| {
        let (since, found) = (before.map(|b| b.name.clone()), found?);
        // one that goes back, or stays where the other is, brought nothing
        let breaking = if found.commits > 0 { found.breaking() } else { 0 };
        let told = if found.commits > 0 { found.told } else { Vec::new() };
        Some((tag.to_string(), ReleaseBrought { since, commits: found.commits, breaking, changes: first_two(told) }))
    });
    let first =
        first.iter().map(|(tag, ..)| (tag.to_string(), ReleaseBrought { since: None, commits: 0, breaking: 0, changes: Vec::new() }));
    after.chain(first).collect()
}

/// Releases as they are shown, for this viewer; with `details`, what each brought and where it runs.
pub async fn views(state: &AppState, principal: &Principal, p: &Project, list: Vec<Release>, details: bool) -> ApiResult<Vec<ReleaseDto>> {
    let code = svc::sees_code(state, principal, p).await;
    let ids: Vec<i64> = list.iter().map(|r| r.id).collect();
    let mut links = svc::visible_links(state, p, code, &ids).await?;
    let out = forgust_db::releases::out(&state.db, p.id, RELEASES).await?;
    let latest = latest(&out);
    // every tagged commit at once (one listing, not two git calls per release)
    let mut tags = if code { state.storage.refs(p.id, TAGS).await? } else { Vec::new() };
    let mut told = HashMap::new();
    let mut running: HashMap<String, Vec<GraphEnvironment>> = HashMap::new();
    if code && details {
        let released: HashSet<&str> = out.iter().map(|r| r.tag_name.as_str()).chain(list.iter().map(|r| r.tag_name.as_str())).collect();
        tags.retain(|t| t.name.strip_prefix(TAGS).is_some_and(|name| released.contains(name)));
        let released = super::repo::tagged(&tags);
        let at: HashMap<&str, &str> = released.iter().map(|t| (t.name.as_str(), t.commit.as_str())).collect();
        let of: Vec<(&str, &str)> =
            list.iter().filter_map(|r| at.get_key_value(r.tag_name.as_str()).map(|(tag, commit)| (*tag, *commit))).collect();
        let commits: Vec<String> = of.iter().map(|(_, commit)| commit.to_string()).collect();
        for e in forgust_db::environments::running(&state.db, p.id, &commits).await? {
            running.entry(e.sha.clone()).or_default().push(e.into());
        }
        told = brought(state, p, released.clone(), &of).await;
    }
    let mut tagged: HashMap<String, forgust_storage::CommitSummary> =
        tags.into_iter().filter_map(|r| Some((r.name.strip_prefix(TAGS)?.to_string(), r.commit?))).collect();
    let items: Vec<(&str, &str)> = list.iter().map(|r| (r.description.as_str(), r.tag_name.as_str())).collect();
    let mut html = crate::services::refs::render_at(state, p, &items, code, principal.search_viewer()).await.into_iter();
    let rights = svc::rights(state, principal, p).await?;
    let mut shown = Vec::new();
    for r in list {
        let commit =
            tagged.remove(&r.tag_name).map(|c| CommitBrief { short_id: c.id[..8.min(c.id.len())].to_string(), id: c.id, title: c.subject });
        let mine: Vec<ReleaseLink> = links.extract_if(.., |l| l.release_id == r.id).collect();
        let sources = ["zip", "tar.gz"]
            .iter()
            .filter(|_| code)
            .map(|f| Source {
                format: f.to_string(),
                url: format!("/api/v1/projects/{}/repository/archive?ref={}&format={f}", p.id, svc::encode_tag(&r.tag_name)),
            })
            .collect();
        shown.push(ReleaseDto {
            description_html: html.next().unwrap_or_default(),
            can_change: rights.on(&r.tag_name),
            upcoming_release: r.released_at > Utc::now(),
            latest: latest.as_ref() == Some(&r.tag_name),
            links: mine.into_iter().map(|l| link_dto(state, p, &r.tag_name, l)).collect(),
            brought: told.remove(&r.tag_name),
            // two tags may be on one commit
            environments: commit.as_ref().and_then(|c| running.get(&c.id).cloned()).unwrap_or_default(),
            commit,
            sources,
            release: r,
        });
    }
    Ok(shown)
}

async fn one(state: &AppState, principal: &Principal, p: &Project, r: Release, details: bool) -> ApiResult<ReleaseDto> {
    views(state, principal, p, vec![r], details).await?.pop().ok_or(ApiError::NotFound)
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DetailsQuery {
    /// Also what each release brought since the one before it, and the environments that run it.
    #[serde(default)]
    details: bool,
}

impl DetailsQuery {
    /// Whether to work them out: past what one address may ask signed out, the releases come without.
    fn asked(&self, state: &AppState, v: &Principal, ip: ClientIp) -> bool {
        self.details && heavy_read_allowed(state, v, ip).is_ok()
    }
}

/// Releases, newest first.
#[utoipa::path(get, path = "/api/v1/projects/{id}/releases", params(DetailsQuery), responses((status = 200, body = Vec<ReleaseDto>)), tag = "releases")]
pub async fn list(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(pg): Query<Paging>,
    Query(q): Query<DetailsQuery>,
) -> ApiResult<Response> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    let list = forgust_db::releases::list(&state.db, p.id, pg.limit(), pg.offset()).await?;
    let total = forgust_db::releases::count(&state.db, p.id).await?;
    let mut r = Json(views(&state, &v, &p, list, q.asked(&state, &v, ip)).await?).into_response();
    r.headers_mut().insert("x-total", HeaderValue::from(total));
    Ok(r)
}

/// One release by its tag: notes, links, those beside it, and the tagged commit and source archives for those who read the code.
#[utoipa::path(get, path = "/api/v1/projects/{id}/releases/{tag}", params(DetailsQuery), responses((status = 200, body = ReleaseDetail)), tag = "releases")]
pub async fn show(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path((id, tag)): Path<(String, String)>,
    Query(q): Query<DetailsQuery>,
) -> ApiResult<Json<ReleaseDetail>> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    let r = svc::find(&state, &v, &p, &tag).await?;
    let name = |r: Out| ReleaseName { tag_name: r.tag_name, name: r.name };
    let (older, newer) = forgust_db::releases::beside(&state.db, &r).await?;
    let release = one(&state, &v, &p, r, q.asked(&state, &v, ip)).await?;
    Ok(Json(ReleaseDetail { release, older: older.map(name), newer: newer.map(name) }))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateReleaseBody {
    pub tag_name: String,
    pub name: Option<String>,
    pub description: Option<String>,
    /// Where to create the tag when it does not exist.
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    /// Makes that new tag annotated.
    pub tag_message: Option<String>,
    pub released_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub links: Vec<NewLink>,
}

/// Create a release (Developer+), and its tag when `ref` is given and the tag is new.
#[utoipa::path(post, path = "/api/v1/projects/{id}/releases", request_body = CreateReleaseBody, responses((status = 201, body = ReleaseDto)), tag = "releases")]
pub async fn create(
    State(state): State<AppState>,
    JobOrViewer(v): JobOrViewer,
    Path(id): Path<String>,
    Json(b): Json<CreateReleaseBody>,
) -> ApiResult<Response> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    let r = svc::create(&state, &v, &p, new_release(&b)).await?;
    Ok((StatusCode::CREATED, Json(one(&state, &v, &p, r, false).await?)).into_response())
}

pub fn new_release(b: &CreateReleaseBody) -> NewRelease<'_> {
    NewRelease {
        tag_name: &b.tag_name,
        name: b.name.as_deref(),
        description: b.description.as_deref(),
        git_ref: b.git_ref.as_deref(),
        tag_message: b.tag_message.as_deref(),
        released_at: b.released_at,
        links: &b.links,
    }
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateReleaseBody {
    pub name: Option<String>,
    pub description: Option<String>,
    pub released_at: Option<DateTime<Utc>>,
}

/// Change a release's name, notes or release date (Developer+, or a CI job of the project acting for one).
#[utoipa::path(put, path = "/api/v1/projects/{id}/releases/{tag}", request_body = UpdateReleaseBody, responses((status = 200, body = ReleaseDto)), tag = "releases")]
pub async fn update(
    State(state): State<AppState>,
    JobOrViewer(v): JobOrViewer,
    Path((id, tag)): Path<(String, String)>,
    Json(b): Json<UpdateReleaseBody>,
) -> ApiResult<Json<ReleaseDto>> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    let r = svc::update(
        &state,
        &v,
        &p,
        &tag,
        ReleaseChange { name: b.name.as_deref(), description: b.description.as_deref(), released_at: b.released_at },
    )
    .await?;
    Ok(Json(one(&state, &v, &p, r, false).await?))
}

/// Delete a release; its tag stays.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/releases/{tag}", responses((status = 204)), tag = "releases")]
pub async fn delete(
    State(state): State<AppState>,
    JobOrViewer(v): JobOrViewer,
    Path((id, tag)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    svc::delete(&state, &v, &p, &tag).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Add a link (an asset) to a release, at most 100 (Developer+, or a CI job of the project acting for one).
#[utoipa::path(post, path = "/api/v1/projects/{id}/releases/{tag}/links", request_body = NewLink, responses((status = 201, body = LinkDto)), tag = "releases")]
pub async fn add_link(
    State(state): State<AppState>,
    JobOrViewer(v): JobOrViewer,
    Path((id, tag)): Path<(String, String)>,
    Json(l): Json<NewLink>,
) -> ApiResult<Response> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    let link = svc::add_link(&state, &v, &p, &tag, &l).await?;
    Ok((StatusCode::CREATED, Json(link_dto(&state, &p, &tag, link))).into_response())
}

/// Delete a link of a release (Developer+, or a CI job of the project acting for one).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/releases/{tag}/links/{link_id}", responses((status = 204)), tag = "releases")]
pub async fn delete_link(
    State(state): State<AppState>,
    JobOrViewer(v): JobOrViewer,
    Path((id, tag, link_id)): Path<(String, String, i64)>,
) -> ApiResult<StatusCode> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    svc::delete_link(&state, &v, &p, &tag, link_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct ImmutableReleases {
    pub enabled: bool,
}

/// Whether the releases made in the project from now on are immutable.
#[utoipa::path(get, path = "/api/v1/projects/{id}/immutable_releases", responses((status = 200, body = ImmutableReleases)), tag = "releases")]
pub async fn immutable(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<ImmutableReleases>> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    Ok(Json(ImmutableReleases { enabled: forgust_db::releases::immutable(&state.db, p.id).await? }))
}

/// Make the project's releases immutable from now on, or not (Maintainers). An immutable release keeps its tag and its links, all given as it is created: a tool that adds them after is refused. Its name, notes and date may change. Once it is deleted, its tag's name can't be used again. The releases already made stay as they are.
#[utoipa::path(put, path = "/api/v1/projects/{id}/immutable_releases", request_body = ImmutableReleases, responses((status = 200, body = ImmutableReleases)), tag = "releases")]
pub async fn set_immutable(
    State(state): State<AppState>,
    SignedIn(_, v): SignedIn,
    Path(id): Path<String>,
    Json(b): Json<ImmutableReleases>,
) -> ApiResult<Json<ImmutableReleases>> {
    let p = project_for(&state, &v, &id, ProjectAction::Admin).await?;
    svc::set_immutable(&state, &v, &p, b.enabled).await?;
    Ok(Json(b))
}

#[derive(Deserialize, ToSchema)]
pub struct HideReminder {
    /// For good, rather than until the project's next release.
    #[serde(default)]
    pub for_good: bool,
}

/// Put away the reminder of what the project has not released yet, for yourself alone: until its
/// next release, or for good (Developer+, not from a CI job).
#[utoipa::path(put, path = "/api/v1/projects/{id}/release_reminder", request_body = HideReminder, responses((status = 204)), tag = "releases")]
pub async fn hide_reminder(
    State(state): State<AppState>,
    SignedIn(u, v): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<HideReminder>,
) -> ApiResult<StatusCode> {
    let p = releases_there(&state, &v, &id).await?;
    forgust_db::releases::hide_reminder(&state.db, u.id, p.id, req.for_good).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Bring that reminder back.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/release_reminder", responses((status = 204)), tag = "releases")]
pub async fn show_reminder(State(state): State<AppState>, SignedIn(u, v): SignedIn, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let p = releases_there(&state, &v, &id).await?;
    forgust_db::releases::show_reminder(&state.db, u.id, p.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The project, for a person who may push to it, acting directly: those the reminder is for.
async fn releases_there(state: &AppState, v: &Principal, id: &str) -> ApiResult<Project> {
    if v.direct_user().is_none() {
        return Err(ApiError::Unauthorized);
    }
    project_for(state, v, id, ProjectAction::Push).await
}

/// Upload a file (multipart, part `file`) to show or link in Markdown, or to attach
/// to a release.
#[utoipa::path(post, path = "/api/v1/projects/{id}/uploads", responses((status = 201, body = Uploaded)), tag = "projects")]
pub async fn upload(
    State(state): State<AppState>,
    JobOrViewer(v): JobOrViewer,
    Path(id): Path<String>,
    multipart: Multipart,
) -> ApiResult<Response> {
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    if matches!(v, Principal::Anonymous) {
        return Err(ApiError::Unauthorized);
    }
    let u = uploads::store(&state, &v, &p, multipart).await?;
    Ok((StatusCode::CREATED, Json(uploads::describe(&u))).into_response())
}
