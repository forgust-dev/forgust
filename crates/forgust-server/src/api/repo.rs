//! Repository browsing (M2). Results keyed by immutable object IDs are cached as
//! rendered JSON (architecture: Caching); ref → commit lookups are never cached.

use std::collections::HashMap;
use std::future::Future;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use forgust_db::merge_requests::OfBranch;
use forgust_db::projects::Project;
use forgust_storage::{ArchiveFormat, DiffOptions, EntryKind, RefInfo, TreeEntry};
use serde::{Deserialize, Serialize};
use tokio_util::io::ReaderStream;
use utoipa::ToSchema;

use super::project_for;
use crate::auth::Viewer;
use crate::auth::authz::{ProjectAction, can_project};
use crate::error::{ApiError, ApiResult};
use crate::languages::is_binary;
use crate::render;
use crate::services::branches::{BranchGroup, DeletedBranches, HEADS, Merges, SeenBranch, short};
use crate::services::origin_links;
use crate::services::versions::{Tagged, Versions};
use crate::state::{AppState, ResponseCache};

fn json_bytes(b: Bytes) -> Response {
    let mut r = Response::new(Body::from(b));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

/// Serve from cache or compute, serialize and store.
pub(crate) async fn cached<T, F, Fut>(state: &AppState, key: String, f: F) -> ApiResult<Response>
where
    T: Serialize,
    F: FnOnce() -> Fut,
    Fut: Future<Output = ApiResult<T>>,
{
    Ok(json_bytes(cached_bytes(state, key, f).await?))
}

async fn cached_bytes<T, F, Fut>(state: &AppState, key: String, f: F) -> ApiResult<Bytes>
where
    T: Serialize,
    F: FnOnce() -> Fut,
    Fut: Future<Output = ApiResult<T>>,
{
    if let Some(b) = state.cache.get(&key).await {
        return Ok(b);
    }
    let v = f().await?;
    let b = Bytes::from(serde_json::to_vec(&v).map_err(|e| ApiError::Internal(e.into()))?);
    state.cache.put(key, b.clone()).await;
    Ok(b)
}

/// An answer whose `field` is a rendered text, its links to the project itself, where it was
/// imported from, leading here. After the cache, never in it: an issue's title and state change,
/// and not everyone sees each.
async fn linked_here(state: &AppState, p: &Project, v: &crate::auth::Principal, answer: Bytes, field: &str) -> ApiResult<Response> {
    let origins = origin_links::origins(state, p).await;
    if !origin_links::may_link(&answer, &origins) {
        return Ok(json_bytes(answer));
    }
    let mut answer: serde_json::Value = serde_json::from_slice(&answer).map_err(|e| ApiError::Internal(e.into()))?;
    if let Some(serde_json::Value::String(html)) = answer.get_mut(field) {
        let here = origin_links::find(state, p, &origins, &render::outside_links(html), true, v.search_viewer()).await;
        *html = render::link_here(html, &here);
    }
    Ok(Json(answer).into_response())
}

pub(crate) async fn readable(state: &AppState, viewer: &crate::auth::Principal, id: &str) -> ApiResult<Project> {
    project_for(state, viewer, id, ProjectAction::ReadCode).await
}

/// Resolve a branch, tag or commit to a commit ID.
pub(crate) async fn commit_of(state: &AppState, p: &Project, rev: Option<&str>) -> ApiResult<(String, String)> {
    let rev = match rev.filter(|r| !r.is_empty()) {
        Some(r) => r.to_string(),
        None => p.default_branch.clone().ok_or(ApiError::NotFound)?,
    };
    let full = crate::services::edits::qualify(state, p.id, &rev).await?;
    let id = state.storage.resolve(p.id, &full).await?.ok_or(ApiError::NotFound)?;
    Ok((rev, id))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RefPath {
    /// Branch, tag or commit; the default branch without one.
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    /// A path in the repository; the top folder without one.
    #[serde(default)]
    pub path: String,
}

#[derive(Serialize, ToSchema)]
pub struct RefResolved {
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub commit: String,
    pub path: String,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ResolveQuery {
    /// `<ref>/<path>` as found in `/-/tree/` and `/-/blob/` URLs; refs may contain
    /// slashes, so the longest prefix that names a ref wins.
    pub path: String,
}

/// Split `feature/x/src/main.rs` into ref `feature/x` and path `src/main.rs`.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/resolve", params(ResolveQuery), responses((status = 200, body = RefResolved)), tag = "repository")]
pub async fn resolve(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<ResolveQuery>,
) -> ApiResult<axum::Json<RefResolved>> {
    let p = readable(&state, &v, &id).await?;
    Ok(axum::Json(split_ref(&state, &p, &q.path).await?))
}

pub async fn split_ref(state: &AppState, p: &Project, ref_and_path: &str) -> ApiResult<RefResolved> {
    let segs: Vec<&str> = ref_and_path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        let (git_ref, commit) = commit_of(state, p, None).await?;
        return Ok(RefResolved { git_ref, commit, path: String::new() });
    }
    for i in (1..=segs.len().min(16)).rev() {
        let candidate = segs[..i].join("/");
        if !forgust_storage::validate_rev(&candidate) {
            continue;
        }
        for full in [format!("refs/heads/{candidate}"), format!("refs/tags/{candidate}")] {
            if let Some(commit) = state.storage.resolve(p.id, &full).await? {
                return Ok(RefResolved { git_ref: candidate, commit, path: segs[i..].join("/") });
            }
        }
    }
    let first = segs[0];
    if first.len() >= 7
        && first.len() <= 64
        && first.bytes().all(|b| b.is_ascii_hexdigit())
        && let Some(commit) = state.storage.resolve(p.id, first).await?
    {
        return Ok(RefResolved { git_ref: first.to_string(), commit, path: segs[1..].join("/") });
    }
    Err(ApiError::NotFound)
}

#[derive(Serialize, ToSchema)]
pub struct TreeResponse {
    pub commit: String,
    pub path: String,
    pub entries: Vec<TreeEntry>,
    /// Last commit that touched this directory.
    pub last_commit: Option<forgust_storage::CommitInfo>,
}

/// The entries of a folder at a ref (the default branch and top folder by default), and the last commit to touch it.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/tree", responses((status = 200, body = TreeResponse)), tag = "repository")]
pub async fn tree(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<RefPath>,
) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let path = q.path.trim_matches('/').to_string();
    let key = ResponseCache::key(p.id, "tree", &[&commit, &path]);
    cached(&state, key, || async {
        let entries = state.storage.tree(p.id, &commit, &path).await?;
        let mut last_commit = state.storage.log(p.id, &commit, Some(&path), 0, 1).await?.pop();
        crate::services::people::link_commits(&state, last_commit.as_mut()).await;
        Ok(TreeResponse { commit: commit.clone(), path: path.clone(), entries, last_commit })
    })
    .await
}

#[derive(Serialize, ToSchema)]
pub struct PathCommit {
    pub path: String,
    /// Last commit that touched this entry (none when it could not be found in time).
    pub commit: Option<forgust_storage::CommitInfo>,
}

#[derive(Serialize, ToSchema)]
pub struct LastCommits {
    pub commit: String,
    pub entries: Vec<PathCommit>,
    /// False when the time budget ran out before every entry was found: ask again later.
    pub complete: bool,
}

/// Entries looked up per directory, and the time spent on them per request.
const LAST_COMMITS_MAX: usize = 1000;
const LAST_COMMITS_BUDGET: std::time::Duration = std::time::Duration::from_secs(15);
/// Up to this many entries still missing are looked up by name: git compares
/// each commit with every name, so more are faster as the whole directory.
const LAST_COMMITS_BY_NAME: usize = 50;

/// The last commit of each entry of a directory. Cached per commit once complete.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/last_commits", responses((status = 200, body = LastCommits)), tag = "repository")]
pub async fn last_commits(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<RefPath>,
) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let path = q.path.trim_matches('/').to_string();
    let key = ResponseCache::key(p.id, "last_commits", &[&commit, &path]);
    if let Some(b) = state.cache.get(&key).await {
        return Ok(json_bytes(b));
    }
    let entries = state.storage.tree(p.id, &commit, &path).await?;
    // each entry is cached on its own, so a retry after the budget ran out
    // only looks up what is still missing
    let mut entries: Vec<PathCommit> =
        entries.into_iter().take(LAST_COMMITS_MAX).map(|e| PathCommit { path: e.path, commit: None }).collect();
    let entry_key = |path: &str| ResponseCache::key(p.id, "last_commit", &[&commit, path]);
    for e in &mut entries {
        e.commit = state.cache.get(&entry_key(&e.path)).await.and_then(|b| serde_json::from_slice(&b).ok());
    }
    let missing: Vec<String> = entries.iter().filter(|e| e.commit.is_none()).map(|e| e.path.clone()).collect();
    let mut complete = true;
    if !missing.is_empty() {
        let by_name = missing.len() < entries.len() && missing.len() <= LAST_COMMITS_BY_NAME;
        let only = if by_name { missing.as_slice() } else { &[] };
        let (mut found, all) = state.storage.last_commits(p.id, &commit, &path, only, LAST_COMMITS_BUDGET).await?;
        for e in entries.iter_mut().filter(|e| e.commit.is_none()) {
            e.commit = found.remove(&e.path);
            if let Some(b) = e.commit.as_ref().and_then(|c| serde_json::to_vec(c).ok()) {
                state.cache.put(entry_key(&e.path), Bytes::from(b)).await;
            }
        }
        complete = all || entries.iter().all(|e| e.commit.is_some());
    }
    crate::services::people::link_commits(&state, entries.iter_mut().filter_map(|e| e.commit.as_mut())).await;
    let body = LastCommits { commit, complete, entries };
    let b = Bytes::from(serde_json::to_vec(&body).map_err(|e| ApiError::Internal(e.into()))?);
    if complete {
        state.cache.put(key, b.clone()).await;
    }
    Ok(json_bytes(b))
}

#[derive(Serialize, ToSchema)]
pub struct RepoStats {
    pub commit: String,
    /// Git objects on disk (loose and packed).
    pub repository_bytes: u64,
    pub lfs_bytes: i64,
    pub lfs_objects: i64,
    /// By file extension, largest first (documentation and vendored paths left out).
    pub languages: Vec<crate::languages::LanguageShare>,
    /// The tree was too large to count every file.
    pub languages_truncated: bool,
    /// Commits reachable from `commit`.
    pub commit_count: u64,
}

/// Repository statistics at a ref (the default branch by default): disk size, LFS usage, languages, commit count.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/stats", responses((status = 200, body = RepoStats)), tag = "repository")]
pub async fn stats(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<RefPath>,
) -> ApiResult<Json<RepoStats>> {
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    // the language count only depends on the commit
    let key = ResponseCache::key(p.id, "languages", &[&commit]);
    let (languages, languages_truncated): (Vec<crate::languages::LanguageShare>, bool) =
        match state.cache.get(&key).await.and_then(|b| serde_json::from_slice(&b).ok()) {
            Some(v) => v,
            None => {
                let (files, truncated) = state.storage.tree_sizes(p.id, &commit, 1_000_000).await?;
                let v = (crate::languages::breakdown(files.iter().map(|(p, s)| (p.as_str(), *s))), truncated);
                if let Ok(b) = serde_json::to_vec(&v) {
                    state.cache.put(key, Bytes::from(b)).await;
                }
                v
            }
        };
    let count_key = ResponseCache::key(p.id, "commit_count", &[&commit]);
    let (repository_bytes, (lfs_objects, lfs_bytes), commit_count) = tokio::try_join!(
        async { state.storage.disk_size(p.id).await.map_err(ApiError::from) },
        async { Ok::<_, ApiError>(forgust_db::lfs::project_usage(&state.db, p.id).await?) },
        async {
            // one walk of the history per commit
            if let Some(n) = state.cache.get(&count_key).await.and_then(|b| std::str::from_utf8(&b).ok()?.parse().ok()) {
                return Ok::<u64, ApiError>(n);
            }
            let n = state.storage.commit_count(p.id, &commit).await?;
            state.cache.put(count_key.clone(), Bytes::from(n.to_string())).await;
            Ok(n)
        },
    )?;
    Ok(Json(RepoStats { commit, repository_bytes, lfs_bytes, lfs_objects, languages, languages_truncated, commit_count }))
}

/// Lines of code at a commit: the files the language bar counts.
#[derive(Serialize, ToSchema)]
pub struct RepoLines {
    pub commit: String,
    /// Every language's lines together.
    pub lines: u64,
    /// Most first.
    pub languages: Vec<crate::languages::LanguageLines>,
    /// The tree is too large to read whole: no line is counted.
    pub too_large: bool,
}

/// Past this many bytes or files, a tree's lines are not counted: each file would be read (and
/// git's list of them stays well under what a command may print).
const LINES_MAX_BYTES: u64 = 512 << 20;
const LINES_MAX_FILES: usize = 100_000;

/// Lines of code on the default branch, in all and per language: the files the language bar
/// counts, documentation and vendored paths left out. Counted once per commit, on that branch
/// only: any commit would read a whole tree each time.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/lines", responses((status = 200, body = RepoLines)), tag = "repository")]
pub async fn lines(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, None).await?;
    cached(&state, ResponseCache::key(p.id, "lines", &[&commit]), || async {
        let (files, truncated) = state.storage.tree_sizes(p.id, &commit, LINES_MAX_FILES).await?;
        if truncated || files.iter().map(|(_, s)| *s).sum::<u64>() > LINES_MAX_BYTES {
            return Ok(RepoLines { commit, lines: 0, languages: Vec::new(), too_large: true });
        }
        // each file's lines, as git counts them: what it adds to an empty tree (none for a binary
        // file); the summary alone, no page of patches (`offset` past the last file)
        let opts = DiffOptions { offset: usize::MAX, limit: 0, max_lines_per_file: 0, paths: None };
        let d = state.storage.diff(p.id, None, &commit, opts).await?;
        let languages = crate::languages::line_breakdown(d.summary.iter().filter_map(|f| Some((f.new_path.as_str(), f.additions?))));
        Ok(RepoLines { lines: languages.iter().map(|l| l.lines).sum(), languages, commit, too_large: false })
    })
    .await
}

#[derive(Serialize, ToSchema)]
pub struct LfsInfo {
    pub oid: String,
    pub size: u64,
    /// The object was uploaded and can be downloaded.
    pub stored: bool,
}

#[derive(Serialize, ToSchema)]
pub struct BlobResponse {
    pub commit: String,
    pub path: String,
    pub name: String,
    pub id: String,
    pub size: u64,
    pub kind: EntryKind,
    pub binary: bool,
    /// Larger than the render limit: only the raw download is offered.
    pub too_large: bool,
    pub image: bool,
    pub language: String,
    /// Highlighted HTML, one entry per line.
    pub lines: Vec<String>,
    /// Rendered Markdown, for `.md` files.
    pub markdown_html: Option<String>,
    pub lfs: Option<LfsInfo>,
    /// What the file's page shows as its Preview besides Markdown, drawn by the browser from the
    /// raw file: a 3D model, or a table. None when the file has none, or not here (empty, too
    /// large, its LFS object not uploaded).
    pub preview: Option<FilePreview>,
}

/// A file's Preview drawn by the browser.
#[derive(Serialize, ToSchema, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FilePreview {
    /// A 3D model to turn and zoom.
    Model { format: ModelFormat },
    /// Delimited text as a table, its first row the head.
    Table { delimiter: Delimiter },
}

#[derive(Serialize, ToSchema, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum ModelFormat {
    Stl,
    Obj,
    Gltf,
    Glb,
}

#[derive(Serialize, ToSchema, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Delimiter {
    /// CSV: quoted fields may hold commas, quotes and line breaks.
    Comma,
    /// TSV: no quoting.
    Tab,
}

/// The largest model the browser is asked to draw: it holds all of it, and a phone's memory is short.
const MODEL_PREVIEW_MAX_BYTES: u64 = 50 << 20;

/// The Preview a file may have, by its name's extension (not a whole name: a file called `obj`).
fn preview_of(name: &str) -> Option<FilePreview> {
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    Some(match ext.to_ascii_lowercase().as_str() {
        "stl" => FilePreview::Model { format: ModelFormat::Stl },
        "obj" => FilePreview::Model { format: ModelFormat::Obj },
        "gltf" => FilePreview::Model { format: ModelFormat::Gltf },
        "glb" => FilePreview::Model { format: ModelFormat::Glb },
        "csv" => FilePreview::Table { delimiter: Delimiter::Comma },
        "tsv" => FilePreview::Table { delimiter: Delimiter::Tab },
        _ => return None,
    })
}

/// The most the raw endpoint serves from the repository (an LFS object is streamed, whatever its size).
fn raw_limit(state: &AppState) -> u64 {
    state.cfg.limits.max_raw_bytes.min(crate::config::MAX_RAW_BYTES)
}

async fn render_blob(state: &AppState, p: &Project, git_ref: &str, commit: &str, path: &str) -> ApiResult<BlobResponse> {
    let limit = state.cfg.limits.max_render_bytes;
    let blob = state.storage.blob(p.id, commit, path, limit).await?;
    let name = path.rsplit('/').next().unwrap_or(path).to_string();
    let image = render::is_image(path);
    let lfs = match crate::lfs::parse_pointer(&blob.data) {
        Some((oid, size)) => Some(LfsInfo { stored: forgust_db::lfs::linked_size(&state.db, p.id, &oid).await?.is_some(), oid, size }),
        None => None,
    };
    let binary = lfs.is_some() || is_binary(&blob.data) || blob.kind == EntryKind::Submodule;
    let too_large = blob.truncated;
    let (mut lines, mut markdown_html, mut language) = (Vec::new(), None, String::new());
    if !binary && !too_large {
        let text = String::from_utf8_lossy_owned(blob.data);
        let (hl, images) = (state.highlighter.clone(), state.images.clone());
        let (pth, project_url, git_ref) = (path.to_string(), format!("/{}", p.full_path), git_ref.to_string());
        let (l, lang, md) = tokio::task::spawn_blocking(move || {
            // a Markdown file is also shown rendered, its code highlighted as the file is
            let md = render::is_markdown(&pth).then(|| {
                let dir = pth.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                let extras = render::MarkdownExtras { images: images.as_ref(), code: Some(&hl) };
                render::markdown_with(&text, &project_url, &git_ref, dir, extras)
            });
            (hl.highlight_lines(&pth, &text), hl.language(&pth, text.lines().next().unwrap_or("")), md)
        })
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
        lines = l;
        language = lang;
        markdown_html = md;
    }
    // drawn from the raw file: a model the raw endpoint serves (its LFS object uploaded), within
    // what a browser should hold; a table from text (the render limit)
    let preview = preview_of(&name).filter(|preview| {
        blob.size > 0
            && match preview {
                FilePreview::Model { .. } => {
                    blob.kind != EntryKind::Submodule
                        && match &lfs {
                            Some(l) => l.stored && l.size <= MODEL_PREVIEW_MAX_BYTES,
                            None => blob.size <= MODEL_PREVIEW_MAX_BYTES.min(raw_limit(state)),
                        }
                }
                FilePreview::Table { .. } => !binary && !too_large,
            }
    });
    Ok(BlobResponse {
        commit: commit.to_string(),
        path: path.to_string(),
        name,
        id: blob.id,
        size: blob.size,
        kind: blob.kind,
        binary,
        too_large,
        image,
        language,
        lines,
        markdown_html,
        lfs,
        preview,
    })
}

/// A file at a ref (the default branch by default), highlighted, Markdown rendered; binary or too large: its details only.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/blob", responses((status = 200, body = BlobResponse)), tag = "repository")]
pub async fn blob(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<RefPath>,
) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let (git_ref, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let path = q.path.trim_matches('/').to_string();
    if path.is_empty() {
        return Err(ApiError::bad("path is required"));
    }
    // markdown links depend on the ref name, so it is part of the key
    let key = ResponseCache::key(p.id, "blob", &[&commit, &path, &git_ref]);
    let answer = cached_bytes(&state, key, || render_blob(&state, &p, &git_ref, &commit, &path)).await?;
    if !render::is_markdown(&path) {
        return Ok(json_bytes(answer));
    }
    linked_here(&state, &p, &v, answer, "markdown_html").await
}

/// Raw file. Never served as HTML; LFS pointers resolve to the stored object.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/raw", params(RefPath), responses((status = 200, description = "The file: images and PDFs as such, text as text/plain, the rest as application/octet-stream", content(("application/octet-stream"), ("text/plain"), ("image/png"), ("image/jpeg"), ("image/gif"), ("image/webp"), ("image/svg+xml"), ("application/pdf")))), tag = "repository")]
pub async fn raw(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<RefPath>,
) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    raw_response(&state, &p, &commit, q.path.trim_matches('/')).await
}

pub async fn raw_response(state: &AppState, p: &Project, commit: &str, path: &str) -> ApiResult<Response> {
    let max = raw_limit(state) as usize;
    let blob = state.storage.blob(p.id, commit, path, max).await?;
    if blob.truncated {
        return Err(ApiError::TooLarge("file is too large to serve raw; clone the repository".into()));
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let ctype = safe_content_type(name, &blob.data);
    let mut resp = if let Some((oid, size)) = crate::lfs::parse_pointer(&blob.data) {
        if forgust_db::lfs::linked_size(&state.db, p.id, &oid).await?.is_none() {
            return Err(ApiError::NotFound);
        }
        let (_, stream) = state.blobs.get(&crate::blob::lfs_key(&oid)).await?.ok_or(ApiError::NotFound)?;
        let mut r = Response::new(Body::from_stream(stream));
        r.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(size));
        r
    } else {
        Response::new(Body::from(blob.data))
    };
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&ctype).unwrap_or(HeaderValue::from_static("application/octet-stream")));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=60"));
    Ok(resp)
}

/// Images are served as images; everything else that looks like text is
/// text/plain, never HTML.
fn safe_content_type(name: &str, data: &[u8]) -> String {
    let guess = mime_guess::from_path(name).first_raw().unwrap_or("");
    match guess {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" | "image/x-icon" | "image/avif" => guess.to_string(),
        "image/svg+xml" => "image/svg+xml".into(),
        "application/pdf" => guess.to_string(),
        _ if is_binary(data) => "application/octet-stream".into(),
        _ => "text/plain; charset=utf-8".into(),
    }
}

#[derive(Serialize, ToSchema)]
pub struct ReadmeResponse {
    pub path: String,
    pub html: String,
}

/// The README of a folder at a ref (default branch, top folder by default), rendered to HTML; null when there is none.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/readme", params(RefPath), responses((status = 200, body = Option<ReadmeResponse>)), tag = "repository")]
pub async fn readme(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<RefPath>,
) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let (git_ref, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let dir = q.path.trim_matches('/').to_string();
    let key = ResponseCache::key(p.id, "readme", &[&commit, &dir, &git_ref]);
    let answer = cached_bytes(&state, key, || async {
        let entries = state.storage.tree(p.id, &commit, &dir).await?;
        let mut candidates: Vec<&TreeEntry> =
            entries.iter().filter(|e| e.kind != EntryKind::Tree && e.name.to_ascii_lowercase().starts_with("readme")).collect();
        candidates.sort_by_key(|e| (!render::is_markdown(&e.name), e.name.len()));
        let Some(e) = candidates.first() else { return Ok(None) };
        let blob = state.storage.blob(p.id, &commit, &e.path, state.cfg.limits.max_render_bytes).await?;
        let text = String::from_utf8_lossy_owned(blob.data);
        let html = readme_html(&state, &p, text, render::is_markdown(&e.name), git_ref.clone(), dir.clone()).await?;
        Ok(Some(ReadmeResponse { path: e.path.clone(), html }))
    })
    .await?;
    linked_here(&state, &p, &v, answer, "html").await
}

/// A README: Markdown with its links read in `dir` at `git_ref`, anything else as it is written.
pub(super) async fn readme_html(
    state: &AppState,
    p: &Project,
    text: String,
    markdown: bool,
    git_ref: String,
    dir: String,
) -> ApiResult<String> {
    if !markdown {
        return Ok(format!("<pre>{}</pre>", render::escape_html(&text)));
    }
    let (hl, images) = (state.highlighter.clone(), state.images.clone());
    let project_url = format!("/{}", p.full_path);
    tokio::task::spawn_blocking(move || {
        let extras = render::MarkdownExtras { images: images.as_ref(), code: Some(&hl) };
        render::markdown_with(&text, &project_url, &git_ref, &dir, extras)
    })
    .await
    .map_err(|e| ApiError::Internal(e.into()))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ArchiveQuery {
    /// Branch, tag or commit; the default branch without one.
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    /// `tar.gz` (default), `tar` or `zip`.
    #[serde(default = "tgz")]
    format: String,
}

fn tgz() -> String {
    "tar.gz".into()
}

/// Download the repository at a ref (the default branch by default) as a tar.gz, tar or zip archive.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/archive", params(ArchiveQuery), responses((status = 200, content(("application/gzip"), ("application/x-tar"), ("application/zip")))), tag = "repository")]
pub async fn archive(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: crate::auth::ClientIp,
    Path(id): Path<String>,
    Query(q): Query<ArchiveQuery>,
) -> ApiResult<Response> {
    crate::auth::heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let (git_ref, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let format = ArchiveFormat::from_ext(&q.format).ok_or_else(|| ApiError::bad("format must be tar.gz, tar or zip"))?;
    let prefix = format!("{}-{}", p.path, crate::blob::ascii_name(&git_ref));
    let mut proc = state.storage.archive(p.id, &commit, format, &prefix).await?;
    crate::services::audit_repository_read(&state, &v, &p, "archive", ip.text().as_deref()).await;
    let stdout = std::mem::replace(&mut proc.stdout, Box::pin(tokio::io::empty()));
    tokio::spawn(async move {
        let _ = proc.wait().await;
    });
    let mut r = Response::new(Body::from_stream(ReaderStream::new(stdout)));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(format.content_type()));
    r.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&crate::blob::disposition(&format!("{prefix}.{}", format.ext()), false))
            .unwrap_or(HeaderValue::from_static("attachment")),
    );
    Ok(r)
}

#[derive(Deserialize)]
pub struct CommitsQuery {
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    not: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default = "one")]
    page: usize,
    #[serde(default = "per")]
    per_page: usize,
}

fn one() -> usize {
    1
}
fn per() -> usize {
    40
}

/// The history from a ref (the default branch by default), of one path if given, without the commits another
/// ref has (`not`: those a merge brought are its second parent's, `not` its first), 40 commits a page (at most 100).
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/commits", responses((status = 200, body = [forgust_storage::CommitInfo])), tag = "repository")]
pub async fn commits(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: crate::auth::ClientIp,
    Path(id): Path<String>,
    Query(q): Query<CommitsQuery>,
) -> ApiResult<Response> {
    crate::auth::heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let per_page = q.per_page.clamp(1, 100);
    let skip = q.page.saturating_sub(1).saturating_mul(per_page);
    let path = q.path.trim_matches('/').to_string();
    let not = match q.not.as_deref().filter(|n| !n.is_empty()) {
        Some(_) if !path.is_empty() => return Err(ApiError::bad("`not` and `path` cannot be asked together")),
        Some(n) => Some(commit_of(&state, &p, Some(n)).await?.1),
        None => None,
    };
    let of = [&commit, not.as_deref().unwrap_or_default(), &path, &skip.to_string(), &per_page.to_string()];
    cached(&state, ResponseCache::key(p.id, "log", &of), || async {
        let mut log = match &not {
            Some(not) => {
                state.storage.log_between(p.id, not, &commit, skip.saturating_add(per_page)).await?.into_iter().skip(skip).collect()
            }
            None => state.storage.log(p.id, &commit, if path.is_empty() { None } else { Some(&path) }, skip, per_page).await?,
        };
        crate::services::people::link_commits(&state, &mut log).await;
        Ok(log)
    })
    .await
}

/// One commit, by its SHA.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/commits/{sha}", responses((status = 200, body = forgust_storage::CommitInfo)), tag = "repository")]
pub async fn commit(State(state): State<AppState>, Viewer(v): Viewer, Path((id, sha)): Path<(String, String)>) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let full = state.storage.resolve(p.id, &sha).await?.ok_or(ApiError::NotFound)?;
    let key = ResponseCache::key(p.id, "commit", &[&full]);
    cached(&state, key, || async {
        let mut c = state.storage.commit(p.id, &full).await?.ok_or(ApiError::NotFound)?;
        crate::services::people::link_commits(&state, [&mut c]).await;
        Ok(c)
    })
    .await
}

#[derive(Deserialize)]
pub struct DiffQuery {
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

impl DiffQuery {
    fn options(&self, state: &AppState) -> DiffOptions {
        let max = state.cfg.limits.max_diff_files_per_page;
        DiffOptions {
            offset: self.offset,
            limit: self.limit.unwrap_or(max).clamp(1, max),
            max_lines_per_file: state.cfg.limits.max_diff_lines_per_file,
            paths: None,
        }
    }
}

/// What a commit changed, against its first parent, a page of files at a time.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/commits/{sha}/diff", responses((status = 200, body = forgust_storage::Diff)), tag = "repository")]
pub async fn commit_diff(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, sha)): Path<(String, String)>,
    Query(q): Query<DiffQuery>,
) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let full = state.storage.resolve(p.id, &sha).await?.ok_or(ApiError::NotFound)?;
    let opts = q.options(&state);
    let key = ResponseCache::key(p.id, "cdiff", &[&full, &opts.offset.to_string(), &opts.limit.to_string()]);
    cached(&state, key, || async {
        let info = state.storage.commit(p.id, &full).await?.ok_or(ApiError::NotFound)?;
        let parent = info.parents.first().cloned();
        let mut d = state.storage.diff(p.id, parent.as_deref(), &full, opts).await?;
        highlight_diff(&state, p.id, &mut d).await;
        Ok(d)
    })
    .await
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CompareQuery {
    /// Branch, tag or commit to compare from.
    from: String,
    /// Branch, tag or commit to compare to.
    to: String,
    /// `true`: diff `from..to` directly; default compares from the merge base.
    #[serde(default)]
    straight: bool,
    /// Diff files to skip (paging).
    #[serde(default)]
    offset: usize,
    /// Diff files in this page; at most the instance's limit, which is the default.
    limit: Option<usize>,
}

#[derive(Serialize, ToSchema)]
pub struct CompareResponse {
    pub from: String,
    pub to: String,
    pub merge_base: Option<String>,
    /// The newest 250.
    pub commits: Vec<forgust_storage::CommitInfo>,
    /// How many there are, listed or not.
    pub commit_count: u64,
    pub diff: forgust_storage::Diff,
}

/// Compare two refs: the commits between them (at most 250) and the diff, from their merge base unless `straight`.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/compare", params(CompareQuery), responses((status = 200, body = CompareResponse)), tag = "repository")]
pub async fn compare(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<CompareQuery>,
) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let from =
        state.storage.resolve(p.id, &crate::services::edits::qualify(&state, p.id, &q.from).await?).await?.ok_or(ApiError::NotFound)?;
    let to = state.storage.resolve(p.id, &crate::services::edits::qualify(&state, p.id, &q.to).await?).await?.ok_or(ApiError::NotFound)?;
    let opts = DiffQuery { offset: q.offset, limit: q.limit }.options(&state);
    let key =
        ResponseCache::key(p.id, "compare", &[&from, &to, &q.straight.to_string(), &opts.offset.to_string(), &opts.limit.to_string()]);
    cached(&state, key, || async {
        let base = state.storage.merge_base(p.id, &from, &to).await?;
        let diff_from = if q.straight { Some(from.clone()) } else { base.clone().or(Some(from.clone())) };
        const LISTED: usize = 250;
        let mut commits = state.storage.log_between(p.id, &from, &to, LISTED).await?;
        let commit_count = match commits.len() {
            LISTED => state.storage.count_between(p.id, &from, &to).await?,
            n => n as u64,
        };
        crate::services::people::link_commits(&state, &mut commits).await;
        let mut diff = state.storage.diff(p.id, diff_from.as_deref(), &to, opts).await?;
        highlight_diff(&state, p.id, &mut diff).await;
        Ok(CompareResponse { from: from.clone(), to: to.clone(), merge_base: base, commits, commit_count, diff })
    })
    .await
}

#[derive(Serialize, ToSchema)]
pub struct BranchDto {
    pub name: String,
    pub commit: Option<forgust_storage::CommitSummary>,
    pub default: bool,
    pub protected: bool,
    /// With `details`: commits on this branch that the default branch has not. None of them once it was merged there,
    /// whatever a squash made of its commits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ahead: Option<u64>,
    /// With `details`: commits on the default branch that this branch has not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub behind: Option<u64>,
    /// With `details`: the latest pipeline on this branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<BranchPipeline>,
    /// With `details`: the open merge request from this branch (the newest).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_request: Option<BranchMergeRequest>,
    /// With `details`: the merge request this branch was merged by (into the default one, else the last one), as long as
    /// nothing was pushed to it since and its work is still there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged: Option<BranchMergeRequest>,
}

#[derive(Serialize, ToSchema)]
pub struct BranchPipeline {
    pub iid: i64,
    pub status: String,
}

#[derive(Serialize, ToSchema)]
pub struct BranchMergeRequest {
    pub iid: i64,
    pub title: String,
    pub draft: bool,
    /// The branch it goes into, or went into.
    pub into: String,
}

impl From<forgust_db::merge_requests::OfBranch> for BranchMergeRequest {
    fn from(m: forgust_db::merge_requests::OfBranch) -> Self {
        Self { iid: m.iid, title: m.title, draft: m.draft, into: m.target_branch }
    }
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RefsQuery {
    /// Part of the name (the one of exactly that name comes first).
    #[serde(default)]
    search: String,
    /// Page, from 1.
    #[serde(default = "one")]
    page: usize,
    /// At most 1000 (100 with `details`); 40 by default.
    #[serde(default = "per")]
    per_page: usize,
    /// What the Branches and Tags pages show of each (the pickers do without). A branch: how far it is
    /// from the default one, its latest pipeline, its open merge request, the one it was merged by. A
    /// tag: whether it is a version people wait for, or the last one, and where it is deployed.
    #[serde(default)]
    details: bool,
    /// Branches only: those of this group alone (`branch_groups` counts them).
    group: Option<BranchGroup>,
}

impl RefsQuery {
    /// Whether these are the first of them all.
    pub(super) fn is_the_top(&self) -> bool {
        self.page <= 1 && self.search.is_empty()
    }
}

/// The refs asked for, and how many match. `heavy`: each takes a walk of its history, so a hundred at most.
pub(super) fn page_refs(refs: Vec<RefInfo>, prefix: &str, q: &RefsQuery, heavy: bool) -> (Vec<RefInfo>, usize) {
    let search = q.search.to_lowercase();
    let short = |name: &str| name.trim_prefix(prefix).to_string();
    let mut filtered: Vec<RefInfo> =
        refs.into_iter().filter(|r| search.is_empty() || short(&r.name).to_lowercase().contains(&search)).collect();
    if !search.is_empty()
        && let Some(at) = filtered.iter().position(|r| short(&r.name) == q.search)
    {
        filtered[..=at].rotate_right(1);
    }
    let total = filtered.len();
    let per = q.per_page.clamp(1, if heavy { 100 } else { 1000 });
    (filtered.into_iter().skip(q.page.saturating_sub(1).saturating_mul(per)).take(per).collect(), total)
}

/// These branches as they are answered. `details`: with what is known of each, a walk of their history, given the merge
/// requests that merged them.
async fn branch_rows(state: &AppState, p: &Project, mut refs: Vec<RefInfo>, details: Option<&Merges>) -> ApiResult<Vec<BranchDto>> {
    let rules = forgust_db::protected_branches::list(&state.db, p.id).await?;
    let is_protected = forgust_db::protected_branches::any_matching(&rules);
    if details.is_some() {
        crate::services::people::link_refs(state, &mut refs).await;
    }
    let mut out: Vec<BranchDto> = refs
        .into_iter()
        .map(|r| {
            let name = short(&r).to_string();
            let protected = is_protected(&name);
            BranchDto {
                default: Some(&name) == p.default_branch.as_ref(),
                protected,
                name,
                commit: r.commit,
                ahead: None,
                behind: None,
                pipeline: None,
                merge_request: None,
                merged: None,
            }
        })
        .collect();
    let Some(merges) = details else { return Ok(out) };
    let names: Vec<String> = out.iter().map(|b| b.name.clone()).collect();
    // the default one is no distance from itself
    let others: Vec<String> = out.iter().filter(|b| !b.default).map(|b| b.name.clone()).collect();
    // the git walk and the queries at once
    let counts = async {
        Ok::<_, ApiError>(match &p.default_branch {
            Some(base) => state.storage.ahead_behind(p.id, base, &others).await?,
            None => vec![],
        })
    };
    let pipelines = async { Ok(forgust_db::ci::latest_per_branch(&state.db, p.id, &names).await?) };
    let open = async { Ok(forgust_db::merge_requests::open_per_source_branch(&state.db, p.id, &names).await?) };
    let (counts, pipelines, open, mut merged) = tokio::try_join!(counts, pipelines, open, merges.still(state, p.id, &others))?;
    let mut open: HashMap<String, OfBranch> = open.into_iter().map(|m| (m.source_branch.clone(), m)).collect();
    for b in out.iter_mut() {
        if let Some((_, ahead, behind)) = counts.iter().find(|(n, _, _)| !b.default && *n == b.name) {
            b.ahead = Some(if merges.landed(&b.name) { 0 } else { *ahead });
            b.behind = Some(*behind);
        }
        b.pipeline =
            pipelines.iter().find(|(n, _, _)| *n == b.name).map(|(_, iid, status)| BranchPipeline { iid: *iid, status: status.clone() });
        b.merge_request = open.remove(&b.name).map(Into::into);
        b.merged = merged.remove(&b.name).map(Into::into);
    }
    Ok(out)
}

/// The repository's branches (default and protected flagged), the last changed first, a page at a time, filtered by name; `x-total` counts matches.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/branches", params(RefsQuery), responses((status = 200, body = [BranchDto], headers(("x-total" = usize, description = "Branches matching")))), tag = "repository")]
pub async fn branches(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: crate::auth::ClientIp,
    Path(id): Path<String>,
    Query(q): Query<RefsQuery>,
) -> ApiResult<Response> {
    // a picker's list costs little
    if q.details || q.group.is_some() {
        crate::auth::heavy_read_allowed(&state, &v, ip)?;
    }
    let p = readable(&state, &v, &id).await?;
    let (refs, merges) = match q.group {
        Some(group) => {
            let (refs, merges) = crate::services::branches::sorted(&state, &v, &p).await?.group(group);
            (refs, Some(merges))
        }
        None => (state.storage.refs(p.id, HEADS).await?, None),
    };
    let head = refs.iter().find(|r| Some(short(r)) == p.default_branch.as_deref()).map(|r| r.target.clone());
    let (page, total) = page_refs(refs, HEADS, &q, q.details);
    let details = match merges {
        _ if !q.details => None,
        Some(m) => Some(m),
        None => Some(Merges::of(&state, p.id, head.as_deref(), &page).await?),
    };
    let mut resp = axum::Json(branch_rows(&state, &p, page, details.as_ref()).await?).into_response();
    resp.headers_mut().insert("x-total", HeaderValue::from(total));
    Ok(resp)
}

/// How many rows of each group come with the groups; `branches?group=` has them all.
const FIRST_OF_GROUP: usize = 10;

/// A group of branches: how many there are, and the first ones.
#[derive(Serialize, ToSchema)]
pub struct BranchesOfGroup {
    pub total: usize,
    pub branches: Vec<BranchDto>,
}

/// A project's branches as its Branches page shows them, each in one place.
#[derive(Serialize, ToSchema)]
pub struct BranchGroups {
    /// None while the repository is empty.
    pub default: Option<BranchDto>,
    /// The viewer's, by their pushes, their commits and their merge requests.
    pub mine: BranchesOfGroup,
    /// The others being worked on.
    pub active: BranchesOfGroup,
    /// Those whose work the default branch has already: deleting them loses nothing (`merged_branches/delete`).
    pub merged: BranchesOfGroup,
    /// How many had no commit for three months.
    pub quiet: usize,
}

/// The repository's branches in groups, worked out over all of them: the default one, the viewer's, those in progress and those whose work the default one has already (the first ten of each, the last changed first), and how many are quiet.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/branch_groups", responses((status = 200, body = BranchGroups)), tag = "repository")]
pub async fn branch_groups(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: crate::auth::ClientIp,
    Path(id): Path<String>,
) -> ApiResult<axum::Json<BranchGroups>> {
    crate::auth::heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let sorted = crate::services::branches::sorted(&state, &v, &p).await?;
    let groups = [sorted.mine, sorted.active, sorted.merged];
    let totals = groups.each_ref().map(Vec::len);
    let has_default = sorted.default.is_some();
    // all their rows at once: one walk of the history
    let first = groups.into_iter().flat_map(|g| g.into_iter().take(FIRST_OF_GROUP));
    let rows = branch_rows(&state, &p, sorted.default.into_iter().chain(first).collect(), Some(&sorted.merges)).await?;
    let mut rows = rows.into_iter();
    let default = if has_default { rows.next() } else { None };
    let [mine, active, merged] =
        totals.map(|total| BranchesOfGroup { total, branches: rows.by_ref().take(total.min(FIRST_OF_GROUP)).collect() });
    Ok(axum::Json(BranchGroups { default, mine, active, merged, quiet: sorted.quiet.len() }))
}

#[derive(Deserialize, ToSchema)]
pub struct DeleteMergedBranches {
    /// The branches to delete, each at the commit it was seen at.
    pub branches: Vec<SeenBranch>,
}

/// Delete branches whose work the default one has already (Developer+). Those that are not, or not any more, stay: something was pushed since, a merge request was opened, they are protected.
#[utoipa::path(post, path = "/api/v1/projects/{id}/repository/merged_branches/delete", request_body = DeleteMergedBranches, responses((status = 200, body = DeletedBranches)), tag = "repository")]
pub async fn delete_merged_branches(
    State(state): State<AppState>,
    crate::auth::SignedIn(_, v): crate::auth::SignedIn,
    Path(id): Path<String>,
    axum::Json(req): axum::Json<DeleteMergedBranches>,
) -> ApiResult<axum::Json<DeletedBranches>> {
    let p = readable(&state, &v, &id).await?;
    Ok(axum::Json(crate::services::branches::delete_merged(&state, &v, &p, req.branches).await?))
}

#[derive(Serialize, ToSchema)]
pub struct TagDto {
    pub name: String,
    pub target: String,
    pub annotated: bool,
    /// When it was made; when its commit was, for one that is not annotated: git keeps nothing else.
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub commit: Option<forgust_storage::CommitSummary>,
    /// The name of the tag's release, if it has one.
    pub release: Option<String>,
    /// A protected tag rule matches it.
    pub protected: bool,
    /// The viewer may give it a release, and change the one it has.
    pub can_release: bool,
    /// Its release is immutable: it can be neither moved nor deleted.
    pub immutable: bool,
    /// With `details`: a version people wait for (`v1.2.0`), and not a patch (`v1.2.1`), what comes before
    /// a version (`v1.2.0-rc.1`), nor another name.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub notable: bool,
    /// With `details`: the last version, by its number. None in a repository of several packages, each with its own.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub latest: bool,
    /// With `details`: the environments that run its commit.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub environments: Vec<super::graph::GraphEnvironment>,
}

/// Where tags are, among the refs.
pub(super) const TAGS: &str = "refs/tags/";

/// The commit each tag is on, for those that are on one.
pub(super) fn tagged(refs: &[RefInfo]) -> Vec<Tagged> {
    let on = |r: &RefInfo| {
        let c = r.commit.as_ref()?;
        Some(Tagged { name: r.name.strip_prefix(TAGS)?.to_string(), commit: c.id.clone(), at: c.committed_at })
    };
    refs.iter().filter_map(on).collect()
}

/// The repository's tags, a page at a time, filtered by name; `x-total` gives how many match.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/tags", params(RefsQuery), responses((status = 200, body = [TagDto], headers(("x-total" = usize, description = "Tags matching the search")))), tag = "repository")]
pub async fn tags(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<RefsQuery>,
) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let refs = state.storage.refs(p.id, TAGS).await?;
    let all = if q.details { tagged(&refs) } else { vec![] };
    let versions = Versions::of(&all);
    let latest = versions.newest().map(|t| &t.name);
    let (page, total) = page_refs(refs, TAGS, &q, q.details);
    let names: Vec<String> = page.iter().map(|r| r.name.trim_start_matches(TAGS).to_string()).collect();
    let releases = forgust_db::releases::for_tags(&state.db, p.id, &names).await?;
    // not where an immutable release was: its tag has no other
    let bare: Vec<String> = names.into_iter().filter(|n| !releases.iter().any(|r| r.tag_name == *n)).collect();
    let retired = if bare.is_empty() { Vec::new() } else { forgust_db::releases::kept_tags(&state.db, p.id, &bare).await? };
    let rights = crate::services::releases::rights(&state, &v, &p).await?;
    let mut running = vec![];
    if q.details {
        let commits: Vec<String> = page.iter().filter_map(|r| Some(r.commit.as_ref()?.id.clone())).collect();
        running = forgust_db::environments::running(&state.db, p.id, &commits).await?;
    }
    let out: Vec<TagDto> = page
        .into_iter()
        .map(|r| {
            let name = r.name.trim_start_matches(TAGS).to_string();
            let release = releases.iter().find(|x| x.tag_name == name);
            let here = running.iter().filter(|e| r.commit.as_ref().is_some_and(|c| c.id == e.sha));
            TagDto {
                release: release.map(|x| x.name.clone()),
                protected: rights.protects(&name),
                can_release: rights.on(&name) && !retired.iter().any(|k| k.tag_name == name),
                immutable: release.is_some_and(|x| x.immutable),
                notable: versions.get(&name).is_some_and(|v| v.notable()),
                latest: latest == Some(&name),
                environments: here.cloned().map(Into::into).collect(),
                name,
                annotated: r.peeled.is_some(),
                created_at: chrono::DateTime::from_timestamp(r.created_at, 0).unwrap_or_default(),
                target: r.target,
                commit: r.commit,
            }
        })
        .collect();
    let mut resp = axum::Json(out).into_response();
    resp.headers_mut().insert("x-total", HeaderValue::from(total));
    Ok(resp)
}

#[derive(Serialize, ToSchema)]
pub struct BlameResponse {
    pub commit: String,
    pub path: String,
    pub hunks: Vec<forgust_storage::BlameHunk>,
    /// Highlighted HTML per line of the file.
    pub lines: Vec<String>,
}

/// Blame a text file at a ref (the default branch by default): the commit behind each line, and the highlighted lines.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/blame", responses((status = 200, body = BlameResponse)), tag = "repository")]
pub async fn blame(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: crate::auth::ClientIp,
    Path(id): Path<String>,
    Query(q): Query<RefPath>,
) -> ApiResult<Response> {
    crate::auth::heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let path = q.path.trim_matches('/').to_string();
    let key = ResponseCache::key(p.id, "blame", &[&commit, &path]);
    cached(&state, key, || async {
        let blob = state.storage.blob(p.id, &commit, &path, state.cfg.limits.max_render_bytes).await?;
        if blob.truncated || is_binary(&blob.data) {
            return Err(ApiError::TooLarge("blame is not available for binary or very large files".into()));
        }
        let hunks = state.storage.blame(p.id, &commit, &path).await?;
        let text = String::from_utf8_lossy_owned(blob.data);
        let hl = state.highlighter.clone();
        let pth = path.clone();
        let lines = tokio::task::spawn_blocking(move || hl.highlight_lines(&pth, &text)).await.map_err(|e| ApiError::Internal(e.into()))?;
        Ok(BlameResponse { commit: commit.clone(), path: path.clone(), hunks, lines })
    })
    .await
}

/// Highlighted lines of one blob, cached by blob id (and file name, which picks
/// the grammar). None for binary or oversized blobs.
async fn highlighted_blob(
    state: &AppState,
    project_id: i64,
    commit: &str,
    path: &str,
    oid: Option<&str>,
) -> Option<std::sync::Arc<Vec<String>>> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let key = oid.map(|o| ResponseCache::key(project_id, "hlblob", &[o, name]));
    if let Some(k) = &key
        && let Some(b) = state.cache.get(k).await
    {
        return serde_json::from_slice::<Vec<String>>(&b).ok().map(std::sync::Arc::new);
    }
    let blob = state.storage.blob(project_id, commit, path, state.cfg.limits.max_render_bytes).await.ok()?;
    if blob.truncated || is_binary(&blob.data) || crate::lfs::parse_pointer(&blob.data).is_some() {
        return None;
    }
    let text = String::from_utf8_lossy_owned(blob.data);
    let hl = state.highlighter.clone();
    let p = path.to_string();
    let lines = tokio::task::spawn_blocking(move || hl.highlight_lines(&p, &text)).await.ok()?;
    if let Some(k) = key {
        state.cache.put(k, Bytes::from(serde_json::to_vec(&lines).unwrap_or_default())).await;
    }
    Some(std::sync::Arc::new(lines))
}

/// Fill `DiffLine::html` from the highlighted full old and new files, so tokens
/// that span hunk boundaries (strings, comments) are coloured correctly.
pub async fn highlight_diff(state: &AppState, project_id: i64, diff: &mut forgust_storage::Diff) {
    use futures::StreamExt;
    let (from, to) = (diff.from.clone(), diff.to.clone());
    // every file's old and new side highlighted first, a few files at a time
    // (both sides of one at once), then laid onto the lines
    let wanted: Vec<_> = diff
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| !(f.binary || f.collapsed || f.hunks.is_empty()))
        .map(|(i, f)| {
            let old = f.old_oid.clone().filter(|_| f.status != "added").map(|oid| (f.old_path.clone(), oid));
            let new = f.new_oid.clone().filter(|_| f.status != "deleted").map(|oid| (f.new_path.clone(), oid));
            let (from, to) = (&from, &to);
            async move {
                let (old, new) = tokio::join!(
                    async {
                        match &old {
                            Some((path, oid)) => highlighted_blob(state, project_id, from, path, Some(oid)).await,
                            None => None,
                        }
                    },
                    async {
                        match &new {
                            Some((path, oid)) => highlighted_blob(state, project_id, to, path, Some(oid)).await,
                            None => None,
                        }
                    },
                );
                (i, old, new)
            }
        })
        .collect();
    let sides: Vec<_> = futures::stream::iter(wanted).buffered(8).collect().await;
    for (i, old, new) in sides {
        let Some(f) = diff.files.get_mut(i) else { continue };
        for h in f.hunks.iter_mut() {
            for l in h.lines.iter_mut() {
                let pick = |lines: &Option<std::sync::Arc<Vec<String>>>, n: Option<u32>| {
                    lines.as_ref().zip(n).and_then(|(ls, n)| ls.get((n as usize).checked_sub(1)?).cloned())
                };
                l.html = match l.kind {
                    forgust_storage::DiffLineKind::Del => pick(&old, l.old),
                    forgust_storage::DiffLineKind::Add | forgust_storage::DiffLineKind::Context => {
                        pick(&new, l.new).or_else(|| pick(&old, l.old))
                    }
                    forgust_storage::DiffLineKind::NoNewline => None,
                };
            }
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct FileList {
    pub commit: String,
    pub paths: Vec<String>,
    /// More files exist than were listed.
    pub truncated: bool,
}

/// Every file path at a ref, for the "go to file" finder.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/files", params(("ref" = Option<String>, Query, description = "Branch, tag or commit; the default branch without one")), responses((status = 200, body = FileList)), tag = "repository")]
pub async fn files(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<RefPath>,
) -> ApiResult<Response> {
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let key = ResponseCache::key(p.id, "files", &[&commit]);
    cached(&state, key, || async {
        let (paths, truncated) = state.storage.list_paths(p.id, &commit, 100_000).await?;
        Ok(FileList { commit: commit.clone(), paths, truncated })
    })
    .await
}

#[derive(Deserialize, ToSchema)]
pub struct MarkdownBody {
    pub text: String,
}

#[derive(Serialize, ToSchema)]
pub struct MarkdownHtml {
    pub html: String,
}

/// Comment previews: the same sanitized renderer the server uses everywhere.
#[utoipa::path(post, path = "/api/v1/projects/{id}/markdown", request_body = MarkdownBody, responses((status = 200, body = MarkdownHtml)), tag = "repository")]
pub async fn markdown(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    axum::Json(b): axum::Json<MarkdownBody>,
) -> ApiResult<axum::Json<MarkdownHtml>> {
    // a Guest writes issues and comments too
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    let code = can_project(&state, &v, ProjectAction::ReadCode, &p).await?;
    if b.text.len() > 200_000 {
        return Err(ApiError::TooLarge("text is too long".into()));
    }
    let r = p.default_branch.clone().unwrap_or_else(|| "main".into());
    // previews are of comments and descriptions: references link as they will
    Ok(axum::Json(MarkdownHtml { html: crate::services::refs::render_preview(&state, &p, &b.text, &r, code, &v).await }))
}

#[derive(Serialize, ToSchema)]
pub struct DescriptionTemplate {
    /// The file name without `.md`; `Default` fills new descriptions by itself.
    pub name: String,
    pub content: String,
}

/// Description templates on the default branch: `merge_request` from
/// `.gitlab/merge_request_templates/*.md` (or GitHub's pull request template),
/// `issue` from `.gitlab/issue_templates/*.md` (or `.github/ISSUE_TEMPLATE/*.md`).
#[utoipa::path(get, path = "/api/v1/projects/{id}/templates/{kind}", responses((status = 200, body = [DescriptionTemplate])), tag = "repository")]
pub async fn templates(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, kind)): Path<(String, String)>,
) -> ApiResult<axum::Json<Vec<DescriptionTemplate>>> {
    const MAX: usize = 50;
    const MAX_BYTES: usize = 64 << 10;
    // an issue's are for whoever may write one, who may not read the code
    let need = if kind == "issue" { ProjectAction::Read } else { ProjectAction::ReadCode };
    let p = project_for(&state, &v, &id, need).await?;
    let (dirs, files): (&[&str], &[&str]) = match kind.as_str() {
        "merge_request" => (
            &[".gitlab/merge_request_templates", ".github/PULL_REQUEST_TEMPLATE"],
            &[".github/pull_request_template.md", ".github/PULL_REQUEST_TEMPLATE.md", "docs/pull_request_template.md"],
        ),
        "issue" => (&[".gitlab/issue_templates", ".github/ISSUE_TEMPLATE"], &[".github/issue_template.md", ".github/ISSUE_TEMPLATE.md"]),
        _ => return Err(ApiError::bad("kind is merge_request or issue")),
    };
    let Ok((_, commit)) = commit_of(&state, &p, None).await else { return Ok(axum::Json(Vec::new())) };
    let mut paths: Vec<(String, String)> = Vec::new();
    for dir in dirs {
        let Ok(entries) = state.storage.tree(p.id, &commit, dir).await else { continue };
        for e in entries
            .into_iter()
            .filter(|e| matches!(e.kind, EntryKind::Blob | EntryKind::Executable) && e.name.to_ascii_lowercase().ends_with(".md"))
        {
            let name = e.name[..e.name.len() - 3].to_string();
            if !paths.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                paths.push((name, e.path));
            }
        }
    }
    for f in files {
        if paths.is_empty() && state.storage.blob(p.id, &commit, f, 1).await.is_ok() {
            paths.push(("Default".into(), f.to_string()));
        }
    }
    paths.truncate(MAX);
    let mut out = Vec::new();
    for (name, path) in paths {
        if let Ok(b) = state.storage.blob(p.id, &commit, &path, MAX_BYTES).await
            && !b.truncated
            && let Ok(content) = String::from_utf8(b.data)
        {
            out.push(DescriptionTemplate { name, content });
        }
    }
    // Default first, then by name
    out.sort_by_key(|t| (!t.name.eq_ignore_ascii_case("default"), t.name.to_lowercase()));
    Ok(axum::Json(out))
}

#[derive(Deserialize, ToSchema)]
pub struct NewBranch {
    pub branch: String,
    /// A branch, tag or commit to start from.
    #[serde(rename = "ref")]
    pub from: String,
}

/// Create a branch (Developer+; protected patterns apply as for a push).
#[utoipa::path(post, path = "/api/v1/projects/{id}/repository/branches", request_body = NewBranch, responses((status = 200)), tag = "repository")]
pub async fn create_branch(
    State(state): State<AppState>,
    crate::auth::SignedIn(_, v): crate::auth::SignedIn,
    Path(id): Path<String>,
    axum::Json(req): axum::Json<NewBranch>,
) -> ApiResult<axum::Json<serde_json::Value>> {
    let p = readable(&state, &v, &id).await?;
    let sha = crate::services::edits::create_branch(&state, &v, &p, &req.branch, &req.from).await?;
    Ok(axum::Json(serde_json::json!({ "name": req.branch.trim(), "commit": sha })))
}

/// Delete a branch (Developer+; protected patterns apply as for a push); never the default branch.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/repository/branches/{branch}", responses((status = 204)), tag = "repository")]
pub async fn delete_branch(
    State(state): State<AppState>,
    crate::auth::SignedIn(_, v): crate::auth::SignedIn,
    Path((id, branch)): Path<(String, String)>,
) -> ApiResult<axum::http::StatusCode> {
    let p = readable(&state, &v, &id).await?;
    crate::services::edits::delete_branch(&state, &v, &p, &branch).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub struct NewTag {
    pub tag_name: String,
    /// A branch, tag or commit to tag.
    #[serde(rename = "ref")]
    pub from: String,
    /// Makes an annotated tag.
    pub message: Option<String>,
}

/// Create a tag (Developer+); a message makes it annotated.
#[utoipa::path(post, path = "/api/v1/projects/{id}/repository/tags", request_body = NewTag, responses((status = 200, body = crate::services::edits::CreatedTag)), tag = "repository")]
pub async fn create_tag(
    State(state): State<AppState>,
    crate::auth::SignedIn(_, v): crate::auth::SignedIn,
    Path(id): Path<String>,
    axum::Json(req): axum::Json<NewTag>,
) -> ApiResult<axum::Json<crate::services::edits::CreatedTag>> {
    let p = readable(&state, &v, &id).await?;
    Ok(axum::Json(crate::services::edits::create_tag(&state, &v, &p, &req.tag_name, &req.from, req.message.as_deref()).await?))
}

/// Delete a tag; a release on it is deleted too.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/repository/tags/{tag}", responses((status = 204)), tag = "repository")]
pub async fn delete_tag(
    State(state): State<AppState>,
    crate::auth::SignedIn(_, v): crate::auth::SignedIn,
    Path((id, tag)): Path<(String, String)>,
) -> ApiResult<axum::http::StatusCode> {
    let p = readable(&state, &v, &id).await?;
    crate::services::edits::delete_tag(&state, &v, &p, &tag).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub struct CommitBody {
    pub branch: String,
    /// Where a new `branch` starts (default: the default branch).
    pub start_branch: Option<String>,
    pub commit_message: String,
    pub actions: Vec<crate::services::edits::FileAction>,
    /// The branch head the editor loaded; the commit is refused if it moved.
    pub expected_head: Option<String>,
    /// With `start_branch` on an existing branch: replace that branch.
    #[serde(default)]
    pub force: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct ReplayBody {
    /// The branch it is for.
    pub branch: String,
    /// Commit on that branch itself, when its rules let you push there.
    #[serde(default)]
    pub direct: bool,
    /// The commit's message, in place of the one Forgust writes.
    pub message: Option<String>,
    /// The new branch's name, in place of the one Forgust gives it.
    pub source_branch: Option<String>,
}

async fn replay(
    state: &AppState,
    v: &crate::auth::Principal,
    id: &str,
    sha: &str,
    how: crate::services::replay::How,
    req: &ReplayBody,
) -> ApiResult<axum::Json<crate::services::replay::Replayed>> {
    let p = readable(state, v, id).await?;
    let asked = crate::services::replay::Asked {
        onto: &req.branch,
        direct: req.direct,
        dry_run: false,
        message: req.message.as_deref(),
        source: req.source_branch.as_deref(),
    };
    Ok(axum::Json(crate::services::replay::commit(state, v, &p, how, sha, asked).await?))
}

/// Undo a commit on a branch: through a merge request, or with `direct` on the branch itself.
#[utoipa::path(post, path = "/api/v1/projects/{id}/repository/commits/{sha}/revert", request_body = ReplayBody, responses((status = 200, body = crate::services::replay::Replayed)), tag = "repository")]
pub async fn revert_commit(
    State(state): State<AppState>,
    crate::auth::SignedIn(_, v): crate::auth::SignedIn,
    Path((id, sha)): Path<(String, String)>,
    axum::Json(req): axum::Json<ReplayBody>,
) -> ApiResult<axum::Json<crate::services::replay::Replayed>> {
    replay(&state, &v, &id, &sha, crate::services::replay::How::Revert, &req).await
}

/// Take a commit to another branch: through a merge request, or with `direct` on the branch itself.
#[utoipa::path(post, path = "/api/v1/projects/{id}/repository/commits/{sha}/cherry_pick", request_body = ReplayBody, responses((status = 200, body = crate::services::replay::Replayed)), tag = "repository")]
pub async fn cherry_pick_commit(
    State(state): State<AppState>,
    crate::auth::SignedIn(_, v): crate::auth::SignedIn,
    Path((id, sha)): Path<(String, String)>,
    axum::Json(req): axum::Json<ReplayBody>,
) -> ApiResult<axum::Json<crate::services::replay::Replayed>> {
    replay(&state, &v, &id, &sha, crate::services::replay::How::CherryPick, &req).await
}

/// Commit file changes made in the browser (GitLab's shape).
#[utoipa::path(post, path = "/api/v1/projects/{id}/repository/commits", request_body = CommitBody, responses((status = 200, body = crate::services::edits::Committed)), tag = "repository")]
pub async fn create_commit(
    State(state): State<AppState>,
    crate::auth::SignedIn(_, v): crate::auth::SignedIn,
    Path(id): Path<String>,
    axum::Json(req): axum::Json<CommitBody>,
) -> ApiResult<axum::Json<crate::services::edits::Committed>> {
    let p = readable(&state, &v, &id).await?;
    let c = crate::services::edits::commit(
        &state,
        &v,
        &p,
        crate::services::edits::CommitRequest {
            branch: &req.branch,
            start_branch: req.start_branch.as_deref(),
            message: &req.commit_message,
            actions: &req.actions,
            expected_head: req.expected_head.as_deref(),
            force: req.force,
        },
    )
    .await?;
    Ok(axum::Json(c))
}
