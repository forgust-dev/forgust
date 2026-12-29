//! Releases (M7): a name and notes on a tag, with asset links (files uploaded to
//! the project, or anywhere else). GitLab's model, so `glab release` and the
//! `/api/v4` releases API work: deleting the tag deletes the release; deleting a
//! release keeps the tag.
//!
//! Developers create and change releases, and so do CI jobs of the project
//! (job tokens) whose user is a Developer; on a protected tag, only those its
//! rule lets create it, as in GitLab, and only from a protected pipeline. Files stay when their links go (a
//! link may point at any upload of the project, a comment's image included):
//! they are deleted with the project.
//!
//! A project's releases may be immutable (a setting): those made while it is on keep their tag and
//! their links for good. Their name, notes and date may change, and they may be deleted, but
//! their tag's name is never used again ([`refusal`]). Only Forgust adds to one: the tag's SBOM.

use chrono::{DateTime, Utc};
use forgust_db::access::DEVELOPER;
use forgust_db::projects::Project;
use forgust_db::protected_branches::{ProtectedTag, tag_refusal};
use forgust_db::releases::{KeptTag, Release, ReleaseLink};
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::auth::Principal;
use crate::auth::authz::{ProjectAction, project_role, require_project};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const LINK_TYPES: &[&str] = &["other", "runbook", "image", "package"];
pub(crate) const MAX_LINKS: usize = 100;

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct NewLink {
    pub name: String,
    /// `http(s)://` or `ftp://`, or a file uploaded to this project.
    pub url: String,
    /// Serves the link at `/-/releases/<tag>/downloads/<path>`.
    #[serde(alias = "filepath")]
    pub direct_asset_path: Option<String>,
    /// other (default), runbook, image or package
    pub link_type: Option<String>,
}

pub struct NewRelease<'a> {
    pub tag_name: &'a str,
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    /// Where to create the tag when it does not exist yet.
    pub git_ref: Option<&'a str>,
    /// Makes that new tag annotated.
    pub tag_message: Option<&'a str>,
    pub released_at: Option<DateTime<Utc>>,
    pub links: &'a [NewLink],
}

pub struct ReleaseChange<'a> {
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    pub released_at: Option<DateTime<Utc>>,
}

/// The tags immutable releases keep, among refs about to change: whatever writes a tag asks it.
pub struct KeptTags(Vec<KeptTag>);

impl KeptTags {
    /// `refs` by their full names; those that are no tags are nobody's.
    pub async fn among(state: &AppState, project_id: i64, refs: &[&str]) -> sqlx::Result<Self> {
        let tags: Vec<String> = refs.iter().filter_map(|r| r.strip_prefix("refs/tags/")).map(str::to_string).collect();
        if tags.is_empty() {
            return Ok(Self(Vec::new()));
        }
        Ok(Self(forgust_db::releases::kept_tags(&state.db, project_id, &tags).await?))
    }

    /// Why this ref cannot be deleted, or else made or moved: None when it can. A tag whose
    /// release is gone may go too, but not come back.
    pub fn refusal(&self, ref_name: &str, delete: bool) -> Option<String> {
        let tag = ref_name.strip_prefix("refs/tags/")?;
        let k = self.0.iter().find(|k| k.tag_name == tag)?;
        match (k.released, delete) {
            (true, true) => Some(format!("The tag {tag} cannot be deleted: its release is immutable.")),
            (true, false) => Some(format!("The tag {tag} cannot be changed: its release is immutable.")),
            (false, true) => None,
            (false, false) => Some(format!("The tag name {tag} cannot be used again: it was an immutable release's.")),
        }
    }
}

fn require_mutable(r: &Release) -> ApiResult<()> {
    if r.immutable {
        return Err(ApiError::forbidden(format!("the release of {} is immutable: its links cannot change", r.tag_name)));
    }
    Ok(())
}

/// Make the releases to come immutable, or not (Maintainers). Those made stay as they are.
pub async fn set_immutable(state: &AppState, principal: &Principal, p: &Project, on: bool) -> ApiResult<()> {
    require_project(state, principal, ProjectAction::Admin, p).await?;
    if forgust_db::releases::set_immutable(&state.db, p.id, on).await? {
        let action = if on { "immutable_releases_enabled" } else { "immutable_releases_disabled" };
        super::audit(state, principal, action, Some(("project", p.id)), json!({}), None).await;
    }
    Ok(())
}

/// Which of a project's releases one may create, change and delete: to show it (nothing is audited).
pub struct Rights {
    push: bool,
    unprotected_job: bool,
    level: i16,
    rules: Vec<ProtectedTag>,
}

impl Rights {
    /// The release of `tag`: a protected one as its rule says who may create it.
    pub fn on(&self, tag: &str) -> bool {
        self.push && tag_refusal(&self.rules, tag, self.level).is_none() && !(self.unprotected_job && self.protects(tag))
    }

    /// A protected tag rule matches `tag`.
    pub fn protects(&self, tag: &str) -> bool {
        self.rules.iter().any(|r| r.matches(tag))
    }
}

pub async fn rights(state: &AppState, principal: &Principal, p: &Project) -> ApiResult<Rights> {
    let rules = forgust_db::protected_branches::tags(&state.db, p.id).await?;
    let level = crate::hooks::push_level(state, principal, p.id).await?;
    let push =
        if is_own_job(principal, p) { level >= DEVELOPER && !p.archived() } else { project_role(state, principal, p).await?.can_push };
    Ok(Rights { push, unprotected_job: matches!(principal, Principal::Job { protected: false, .. }), level, rules })
}

/// Developer+ (or a CI job of this project acting for one) and, on a protected tag, whom its
/// rule lets create it.
async fn require_release(state: &AppState, principal: &Principal, p: &Project, tag: &str) -> ApiResult<()> {
    require_push(state, principal, p).await?;
    require_tag(state, principal, p, tag).await
}

/// A job acts as its user, but runs what its commit says, which who retried it, rebased or stopped
/// an environment may never have read. A new protected tag starts a protected pipeline of that
/// commit, so only a job of a protected pipeline touches one.
pub async fn refuse_unprotected_job(state: &AppState, p: &Project, tag: &str) -> ApiResult<()> {
    if forgust_db::protected_branches::tags(&state.db, p.id).await?.iter().any(|r| r.matches(tag)) {
        return Err(ApiError::forbidden(format!(
            "{tag} is a protected tag: only a job of a protected branch or tag may create or change its release"
        )));
    }
    Ok(())
}

async fn require_tag(state: &AppState, principal: &Principal, p: &Project, tag: &str) -> ApiResult<()> {
    if matches!(principal, Principal::Job { protected: false, .. }) {
        refuse_unprotected_job(state, p, tag).await?;
    }
    let rules = forgust_db::protected_branches::tags(&state.db, p.id).await?;
    let level = crate::hooks::push_level(state, principal, p.id).await?;
    match tag_refusal(&rules, tag, level) {
        None => {
            let enough = |own: i16| own < DEVELOPER || tag_refusal(&rules, tag, own).is_none();
            crate::auth::authz::past_rule(state, principal, p.id, "Push", enough).await;
            Ok(())
        }
        Some(None) => Err(ApiError::forbidden(format!("{tag} is a protected tag: no one may create or change its release"))),
        Some(Some(role)) => {
            Err(ApiError::forbidden(format!("{tag} is a protected tag: its release requires the {} role", forgust_db::access::name(role))))
        }
    }
}

/// A CI job of this very project: it acts for its user.
fn is_own_job(principal: &Principal, p: &Project) -> bool {
    matches!(principal, Principal::Job { project_id, .. } if *project_id == p.id)
}

async fn require_push(state: &AppState, principal: &Principal, p: &Project) -> ApiResult<()> {
    crate::auth::authz::writable(p)?;
    if !is_own_job(principal, p) {
        return require_project(state, principal, ProjectAction::Push, p).await;
    }
    if crate::hooks::push_level(state, principal, p.id).await? < DEVELOPER {
        return Err(ApiError::forbidden("the job's user cannot create releases here"));
    }
    Ok(())
}

/// Whether the viewer may see the tagged commit and the source archives (Guests see
/// releases, not code).
pub async fn sees_code(state: &AppState, principal: &Principal, p: &Project) -> bool {
    crate::auth::authz::can_project(state, principal, ProjectAction::ReadCode, p).await.unwrap_or(false)
}

/// The links of these releases one may see: all of them for those who read
/// the code (`sees_code`), else not those to files made from it (tags' SBOMs).
pub async fn visible_links(state: &AppState, p: &Project, sees_code: bool, release_ids: &[i64]) -> ApiResult<Vec<ReleaseLink>> {
    let mut links = forgust_db::releases::links(&state.db, release_ids).await?;
    if !sees_code {
        let hidden: std::collections::HashSet<String> =
            forgust_db::releases::code_upload_secrets(&state.db, p.id).await?.into_iter().collect();
        let prefix = uploads_prefix(p);
        links
            .retain(|l| !l.url.strip_prefix(&prefix).and_then(|rest| rest.split('/').next()).is_some_and(|secret| hidden.contains(secret)));
    }
    Ok(links)
}

pub async fn find(state: &AppState, principal: &Principal, p: &Project, tag: &str) -> ApiResult<Release> {
    require_project(state, principal, ProjectAction::Read, p).await?;
    forgust_db::releases::find(&state.db, p.id, tag).await?.ok_or(ApiError::NotFound)
}

fn uploads_prefix(p: &Project) -> String {
    format!("/-/project/{}/uploads/", p.id)
}

/// Links to this project's uploads are kept relative (and shown absolute).
fn normalize_url(state: &AppState, p: &Project, raw: &str) -> ApiResult<String> {
    let raw = raw.trim();
    if raw.len() > 2048 {
        return Err(ApiError::bad("the link is too long"));
    }
    let base = state.cfg.server.external_url.as_str();
    let local = raw.trim_prefix(base);
    if local.starts_with(&uploads_prefix(p)) && !local.contains("..") {
        return Ok(local.to_string());
    }
    match url::Url::parse(raw) {
        Ok(u) if matches!(u.scheme(), "http" | "https" | "ftp") && u.host().is_some() => Ok(raw.to_string()),
        _ => Err(ApiError::bad(format!("`{raw}` is not an http(s) or ftp link, nor a file of this project"))),
    }
}

pub fn absolute_url(state: &AppState, url: &str) -> String {
    if url.starts_with('/') { state.cfg.web_url(url) } else { url.to_string() }
}

fn check_link(l: &NewLink) -> ApiResult<(String, Option<String>, String)> {
    let name = l.name.trim();
    if name.is_empty() || name.len() > 255 {
        return Err(ApiError::bad("a link needs a name of 1-255 characters"));
    }
    let kind = l.link_type.as_deref().unwrap_or("other");
    if !LINK_TYPES.contains(&kind) {
        return Err(ApiError::bad(format!("link_type must be one of {}", LINK_TYPES.join(", "))));
    }
    let path = match l.direct_asset_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(p) => {
            let p = format!("/{}", p.trim_start_matches('/'));
            if p.len() > 1024 || p.split('/').any(|seg| seg == ".." || seg == ".") || p.contains("//") || p.chars().any(char::is_control) {
                return Err(ApiError::bad(format!("`{p}` is not a valid asset path")));
            }
            Some(p)
        }
    };
    Ok((name.to_string(), path, kind.to_string()))
}

async fn insert_link(state: &AppState, e: impl sqlx::PgExecutor<'_>, p: &Project, release_id: i64, l: &NewLink) -> ApiResult<ReleaseLink> {
    let (name, path, kind) = check_link(l)?;
    let url = normalize_url(state, p, &l.url)?;
    forgust_db::releases::add_link(e, release_id, &name, &url, path.as_deref(), &kind)
        .await?
        .ok_or_else(|| ApiError::conflict(format!("this release already has a link named `{name}` or at that path")))
}

/// Holds the pushes to a project off, `tag` being there still.
async fn no_push(state: &AppState, p: &Project, tag: &str) -> ApiResult<tokio::sync::OwnedRwLockWriteGuard<()>> {
    // tried again and again, never waited for: the lock is fair, and one who waits to write holds
    // off every push that comes after, for as long as the one under way lasts
    let until = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let lock = loop {
        if let Ok(lock) = state.repo_locks.get(p.id).try_write_owned() {
            break lock;
        }
        if tokio::time::Instant::now() >= until {
            return Err(ApiError::conflict("a push to this project is still under way: try again once it is done"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    if state.storage.resolve(p.id, &format!("refs/tags/{tag}")).await?.is_none() {
        return Err(ApiError::conflict(format!("tag `{tag}` was just deleted")));
    }
    Ok(lock)
}

pub async fn create(state: &AppState, principal: &Principal, p: &Project, req: NewRelease<'_>) -> ApiResult<Release> {
    require_push(state, principal, p).await?;
    let tag = crate::services::edits::tag_name(req.tag_name)?;
    require_tag(state, principal, p, &tag).await?;
    let description = req.description.unwrap_or("");
    if description.len() > 1_000_000 {
        return Err(ApiError::bad("the description is too long"));
    }
    if req.links.len() > MAX_LINKS {
        return Err(ApiError::bad(format!("at most {MAX_LINKS} links")));
    }
    // all links checked first: no tag is made for a release that is then refused
    let mut seen = std::collections::HashSet::new();
    for l in req.links {
        let (name, path, _) = check_link(l)?;
        normalize_url(state, p, &l.url)?;
        if !seen.insert(format!("n:{name}")) || path.is_some_and(|p| !seen.insert(format!("p:{p}"))) {
            return Err(ApiError::bad("two links share a name or a path"));
        }
    }
    if forgust_db::releases::find(&state.db, p.id, &tag).await?.is_some() {
        return Err(ApiError::conflict(format!("release for `{tag}` already exists")));
    }
    let refname = format!("refs/tags/{tag}");
    if let Some(why) = KeptTags::among(state, p.id, &[&refname]).await?.refusal(&refname, false) {
        return Err(ApiError::conflict(why));
    }
    if state.storage.resolve(p.id, &refname).await?.is_none() {
        let from = req
            .git_ref
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| ApiError::bad(format!("tag `{tag}` does not exist: give a ref to create it from")))?;
        crate::services::edits::write_tag(state, principal, p, &tag, from, req.tag_message).await?;
    }
    let name = req.name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&tag);
    let author = principal.user().map(|u| u.id);
    let immutable = forgust_db::releases::immutable(&state.db, p.id).await?;
    // a push let through before the release is there may still move its tag: those under way end first
    let alone = if immutable { Some(no_push(state, p, &tag).await?) } else { None };
    // with all its links, or not at all: an immutable one could not be mended
    let mut tx = state.db.begin().await?;
    let id = forgust_db::releases::create(&mut *tx, p.id, &tag, name, description, author, req.released_at, immutable)
        .await?
        .ok_or_else(|| ApiError::conflict(format!("release for `{tag}` already exists")))?;
    for l in req.links {
        insert_link(state, &mut *tx, p, id, l).await?;
    }
    tx.commit().await?;
    drop(alone);
    // an SBOM of the tag made before the release
    if let Err(e) = super::sbom::attach(state, p, &tag).await {
        tracing::warn!(project_id = p.id, tag, error = %e, "SBOM not attached to the release");
    }
    let r = forgust_db::releases::find(&state.db, p.id, &tag).await?.ok_or(ApiError::NotFound)?;
    emit(state, p, &r, "create").await;
    // which merge requests it ships (Analytics)
    super::contributors::queue(state, p.id).await;
    super::audit(state, principal, "release_created", Some(("project", p.id)), json!({ "tag": tag }), None).await;
    Ok(r)
}

pub async fn update(state: &AppState, principal: &Principal, p: &Project, tag: &str, c: ReleaseChange<'_>) -> ApiResult<Release> {
    require_release(state, principal, p, tag).await?;
    let was = forgust_db::releases::find(&state.db, p.id, tag).await?.ok_or(ApiError::NotFound)?;
    let name = c.name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&was.name);
    let description = c.description.unwrap_or(&was.description);
    if description.len() > 1_000_000 || name.len() > 1000 {
        return Err(ApiError::bad("the name or description is too long"));
    }
    forgust_db::releases::update(&state.db, was.id, name, description, c.released_at.unwrap_or(was.released_at)).await?;
    let r = forgust_db::releases::find(&state.db, p.id, tag).await?.ok_or(ApiError::NotFound)?;
    emit(state, p, &r, "update").await;
    // what changed, and what it was
    let (before, after) = (audited(&was), audited(&r));
    let mut details = serde_json::Map::new();
    let mut previous = serde_json::Map::new();
    for (key, now) in after {
        if before.get(&key) != Some(&now) {
            previous.insert(key.clone(), before.get(&key).cloned().unwrap_or_default());
            details.insert(key, now);
        }
    }
    // notes that differ only past what is kept of them
    if !details.is_empty() || was.description != r.description {
        details.insert("tag".into(), json!(r.tag_name));
        details.insert("previous".into(), previous.into());
        super::audit(state, principal, "release_updated", Some(("project", p.id)), details.into(), None).await;
    }
    Ok(r)
}

/// The release goes, the tag stays.
pub async fn delete(state: &AppState, principal: &Principal, p: &Project, tag: &str) -> ApiResult<Release> {
    require_release(state, principal, p, tag).await?;
    let r = forgust_db::releases::find(&state.db, p.id, tag).await?.ok_or(ApiError::NotFound)?;
    let links = forgust_db::releases::links(&state.db, &[r.id]).await?;
    emit(state, p, &r, "delete").await;
    forgust_db::releases::delete(&state.db, r.id).await?;
    let mut details = audited(&r);
    details.insert("tag".into(), json!(r.tag_name));
    details.insert("links".into(), links.iter().map(audited_link).collect());
    super::audit(state, principal, "release_deleted", Some(("project", p.id)), details.into(), None).await;
    Ok(r)
}

pub async fn add_link(state: &AppState, principal: &Principal, p: &Project, tag: &str, l: &NewLink) -> ApiResult<ReleaseLink> {
    require_release(state, principal, p, tag).await?;
    let r = forgust_db::releases::find(&state.db, p.id, tag).await?.ok_or(ApiError::NotFound)?;
    require_mutable(&r)?;
    if forgust_db::releases::links(&state.db, &[r.id]).await?.len() >= MAX_LINKS {
        return Err(ApiError::bad(format!("at most {MAX_LINKS} links")));
    }
    let link = insert_link(state, &state.db, p, r.id, l).await?;
    audit_link(state, principal, p, tag, "release_link_added", &link).await;
    Ok(link)
}

/// The most of a release's notes the audit log keeps, in characters.
const MAX_AUDITED: usize = 10_000;

/// What the audit log keeps of a release.
fn audited(r: &Release) -> serde_json::Map<String, Value> {
    let notes = super::chat::truncate(&r.description, MAX_AUDITED);
    [("name", json!(r.name)), ("description", json!(notes)), ("released_at", json!(r.released_at))]
        .map(|(k, v)| (k.to_string(), v))
        .into_iter()
        .collect()
}

fn audited_link(l: &ReleaseLink) -> Value {
    json!({ "name": l.name, "url": l.url, "path": l.direct_asset_path, "link_type": l.link_type })
}

async fn audit_link(state: &AppState, principal: &Principal, p: &Project, tag: &str, action: &str, l: &ReleaseLink) {
    let mut details = audited_link(l);
    details["tag"] = json!(tag);
    super::audit(state, principal, action, Some(("project", p.id)), details, None).await;
}

pub async fn delete_link(state: &AppState, principal: &Principal, p: &Project, tag: &str, link_id: i64) -> ApiResult<ReleaseLink> {
    require_release(state, principal, p, tag).await?;
    let r = forgust_db::releases::find(&state.db, p.id, tag).await?.ok_or(ApiError::NotFound)?;
    require_mutable(&r)?;
    let link = forgust_db::releases::delete_link(&state.db, r.id, link_id).await?.ok_or(ApiError::NotFound)?;
    audit_link(state, principal, p, tag, "release_link_deleted", &link).await;
    Ok(link)
}

/// Where `/-/releases/<tag>/downloads/<path>` goes.
pub async fn download_url(state: &AppState, principal: &Principal, p: &Project, tag: &str, path: &str) -> ApiResult<String> {
    let r = find(state, principal, p, tag).await?;
    let path = format!("/{}", path.trim_start_matches('/'));
    let l = forgust_db::releases::link_by_path(&state.db, r.id, &path).await?.ok_or(ApiError::NotFound)?;
    // a file made from the code (the tag's SBOM): as hidden here as in the release
    if !sees_code(state, principal, p).await && !visible_links(state, p, false, &[r.id]).await?.iter().any(|v| v.id == l.id) {
        return Err(ApiError::NotFound);
    }
    Ok(absolute_url(state, &l.url))
}

/// Tags deleted by a push (or the API): their releases go too, as in GitLab. Not an immutable one:
/// its tag cannot go, so it was made since, on a new tag of that name.
pub async fn on_tags_deleted(state: &AppState, p: &Project, tags: &[String]) -> anyhow::Result<()> {
    let mut found = forgust_db::releases::for_tags(&state.db, p.id, tags).await?;
    found.retain(|r| !r.immutable);
    if found.is_empty() {
        return Ok(());
    }
    for r in &found {
        emit(state, p, r, "delete").await;
    }
    let ids: Vec<i64> = found.iter().map(|r| r.id).collect();
    forgust_db::releases::delete_many(&state.db, &ids).await?;
    Ok(())
}

pub fn web_url(state: &AppState, p: &Project, tag: &str) -> String {
    state.cfg.project_page(&p.full_path, &format!("releases/{}", encode_tag(tag)))
}

/// A tag as one URL segment (`release/v1.0` → `release%2Fv1.0`).
pub fn encode_tag(tag: &str) -> String {
    crate::blob::encode_segment(tag)
}

/// GitLab's `release` hook (`object_kind: release`, action create/update/delete).
async fn emit(state: &AppState, p: &Project, r: &Release, action: &str) {
    let links = forgust_db::releases::links(&state.db, &[r.id]).await.unwrap_or_default();
    let commit = state.storage.resolve(p.id, &format!("refs/tags/{}^{{commit}}", r.tag_name)).await.ok().flatten();
    let payload: Value = json!({
        "object_kind": "release",
        "action": action,
        "id": r.id,
        "tag": r.tag_name,
        "name": r.name,
        "description": r.description,
        "created_at": r.created_at,
        "released_at": r.released_at,
        "url": web_url(state, p, &r.tag_name),
        "project": super::mr::project_json(state, p),
        "commit": { "id": commit },
        "assets": {
            "count": links.len(),
            "links": links.iter().map(|l| json!({ "id": l.id, "name": l.name, "url": absolute_url(state, &l.url), "link_type": l.link_type })).collect::<Vec<_>>(),
        },
    });
    super::webhooks::emit(state, p, "release", payload).await;
}
