//! Python's side of the packages: the index pip and uv read (PEP 503, 592, 658, 691, 700, 714)
//! and the upload twine and uv send. A name the project does not have is not found: it is never
//! looked for on PyPI, where anyone may take it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use forgust_db::packages::{self as pdb, PYPI, PackageFile, Published};
use forgust_db::projects::Project;
use futures::StreamExt;
use serde_json::{Value, json};
use sha2::Digest;
use tower_http::compression::CompressionLayer;

use super::python::{self, normalized};
use crate::auth::authz::{ProjectAction, can_project, require_project};
use crate::auth::{ClientIp, Principal};
use crate::blob::{StreamError, encode_segment};
use crate::error::ApiError;
use crate::render::escape_html;
use crate::services;
use crate::state::AppState;

/// The largest form around a file: its fields repeat the metadata, the README with it.
const MAX_FORM: u64 = 16 << 20;
/// The longest field read of it.
const MAX_FIELD: usize = 4096;
/// How much of a refused upload is still read, so that its sender reads the answer: closed while
/// it sends, the connection would say nothing.
const MAX_DRAINED: u64 = 64 << 20;

const JSON_V1: &str = "application/vnd.pypi.simple.v1+json";
const HTML_V1: &str = "application/vnd.pypi.simple.v1+html";

pub fn router() -> Router<AppState> {
    Router::new()
        // streamed and capped by packages.max_file_bytes
        .route("/projects/{id}/packages/pypi", post(upload).layer(DefaultBodyLimit::disable()))
        .route("/projects/{id}/packages/pypi/", post(upload).layer(DefaultBodyLimit::disable()))
        .route("/projects/{id}/packages/pypi/simple", get(to_index))
        .route("/projects/{id}/packages/pypi/simple/", get(index).layer(CompressionLayer::new()))
        .route("/projects/{id}/packages/pypi/simple/{name}", get(to_package))
        .route("/projects/{id}/packages/pypi/simple/{name}/", get(package).layer(CompressionLayer::new()))
        .route("/projects/{id}/packages/pypi/files/{sha256}/{name}", get(file))
}

/// An answer that is no success, in words: pip, uv and twine show them as they are.
struct Refused(StatusCode, String);

impl Refused {
    fn bad(why: impl Into<String>) -> Self {
        Refused(StatusCode::BAD_REQUEST, why.into())
    }
    fn not_found() -> Self {
        Refused(StatusCode::NOT_FOUND, "Not found".into())
    }
}

impl<E: Into<ApiError>> From<E> for Refused {
    fn from(e: E) -> Self {
        let e = e.into();
        let text = e.to_string();
        // logged there when it is a failure of ours
        Refused(e.into_response().status(), text)
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let mut r = (self.0, format!("{}\n", self.1)).into_response();
        if self.0 == StatusCode::UNAUTHORIZED {
            r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"Forgust\""));
        }
        r
    }
}

/// The project at `id`, for who signs in with `headers`.
async fn access(
    state: &AppState,
    headers: &HeaderMap,
    ip: ClientIp,
    id: &str,
    action: ProjectAction,
) -> Result<(Project, Principal), Refused> {
    if !state.cfg.packages.enabled {
        return Err(Refused(StatusCode::NOT_FOUND, "the package registry is off on this instance".into()));
    }
    let principal = crate::git_http::basic_principal(state, headers, ip).await.map_err(|e| match e {
        ApiError::Unauthorized => Refused(
            StatusCode::UNAUTHORIZED,
            "access denied: sign in with a token that works (a personal, a deploy or a CI job token)".into(),
        ),
        e => e.into(),
    })?;
    let needs = match action {
        ProjectAction::PushPackages => "publishing takes the Developer role, and with a token its write_package_registry scope",
        _ => "installing takes the Reporter role, and with a token its read_package_registry scope",
    };
    let found = async {
        let p = crate::api::load_project(state, id).await?;
        require_project(state, &principal, action, &p).await?;
        Ok(p)
    };
    match found.await {
        Ok(p) => Ok((p, principal)),
        // a deploy token that installs sees nothing else of the project
        Err(ApiError::NotFound) if action == ProjectAction::PushPackages && installs(state, &principal, id).await? => {
            Err(Refused(StatusCode::FORBIDDEN, needs.into()))
        }
        // the same for one that does not exist and one they cannot see
        Err(ApiError::NotFound | ApiError::Unauthorized) => Err(Refused(
            StatusCode::UNAUTHORIZED,
            match principal {
                Principal::Anonymous => "authentication required".into(),
                _ => format!("no such project, or not for this sign-in: {needs}"),
            },
        )),
        Err(ApiError::Forbidden(why)) if why != crate::auth::authz::ARCHIVED => Err(Refused(StatusCode::FORBIDDEN, needs.into())),
        Err(e) => Err(e.into()),
    }
}

/// Whether they may install the project's packages at least.
async fn installs(state: &AppState, principal: &Principal, id: &str) -> Result<bool, ApiError> {
    match crate::api::load_project(state, id).await {
        Ok(p) => can_project(state, principal, ProjectAction::PullPackages, &p).await,
        Err(ApiError::NotFound) => Ok(false),
        Err(e) => Err(e),
    }
}

// ------------------------------------------------------------ the index

/// Whether the index is wanted as JSON, by what `Accept` prefers; HTML when it does not say.
fn wants_json(headers: &HeaderMap) -> bool {
    let (mut json, mut html) = (0.0f32, 0.0f32);
    for accept in headers.get_all(header::ACCEPT).iter().filter_map(|v| v.to_str().ok()) {
        for item in accept.split(',') {
            let mut parts = item.split(';').map(str::trim);
            let kind = parts.next().unwrap_or_default().to_ascii_lowercase();
            let q = parts.find_map(|p| p.strip_prefix("q=")).map_or(1.0, |q| q.parse().unwrap_or(0.0));
            match kind.as_str() {
                JSON_V1 | "application/vnd.pypi.simple.latest+json" => json = json.max(q),
                HTML_V1 | "application/vnd.pypi.simple.latest+html" | "text/html" | "*/*" => html = html.max(q),
                _ => {}
            }
        }
    }
    json > 0.0 && json >= html
}

fn answer(content_type: &'static str, body: String) -> Response {
    let mut r = Response::new(Body::from(body));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    // a version published or yanked is seen at once
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    h.insert(header::VARY, HeaderValue::from_static("Accept, Authorization"));
    r
}

fn html(title: &str, links: &str) -> Response {
    let title = escape_html(title);
    answer(
        "text/html; charset=utf-8",
        format!(
            "<!DOCTYPE html>\n<html>\n<head>\n<meta name=\"pypi:repository-version\" content=\"1.1\">\n<title>{title}</title>\n</head>\n<body>\n<h1>{title}</h1>\n{links}</body>\n</html>\n"
        ),
    )
}

fn moved(to: String) -> Response {
    let mut r = Response::new(Body::empty());
    *r.status_mut() = StatusCode::MOVED_PERMANENTLY;
    if let Ok(v) = HeaderValue::from_str(&to) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r
}

fn index_path(id: &str, name: Option<&str>) -> String {
    let name = name.map(|n| format!("{}/", encode_segment(n))).unwrap_or_default();
    format!("/api/v4/projects/{}/packages/pypi/simple/{name}", encode_segment(id))
}

async fn to_index(Path(id): Path<String>) -> Response {
    moved(index_path(&id, None))
}

async fn to_package(Path((id, name)): Path<(String, String)>) -> Response {
    moved(index_path(&id, Some(&normalized(&name))))
}

/// `GET …/simple/`: the project's packages.
async fn index(State(state): State<AppState>, ip: ClientIp, headers: HeaderMap, Path(id): Path<String>) -> Result<Response, Refused> {
    let (p, _) = access(&state, &headers, ip, &id, ProjectAction::PullPackages).await?;
    let packages = pdb::list(&state.db, p.id, PYPI).await?;
    if wants_json(&headers) {
        let projects: Vec<Value> = packages.iter().map(|k| json!({ "name": k.display_name })).collect();
        return Ok(answer(JSON_V1, json!({ "meta": { "api-version": "1.1" }, "projects": projects }).to_string()));
    }
    let links: String =
        packages.iter().map(|k| format!("<a href=\"{}/\">{}</a><br>\n", encode_segment(&k.name), escape_html(&k.display_name))).collect();
    Ok(html("Simple index", &links))
}

/// Where a file is, from its package's page.
fn file_url(f: &PackageFile) -> String {
    format!("../../files/{}/{}", f.sha256, encode_segment(&f.name))
}

fn file_json(f: &PackageFile) -> Value {
    let mut o = json!({
        "filename": f.name,
        "url": file_url(f),
        "hashes": { "sha256": f.sha256 },
        "size": f.size,
        "upload-time": f.created_at.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string(),
        "yanked": match (f.yanked, &f.yanked_reason) {
            (true, Some(why)) => json!(why),
            (yanked, _) => json!(yanked),
        },
    });
    if let Some(python) = &f.requires_python {
        o["requires-python"] = json!(python);
    }
    if let Some(sha256) = &f.metadata_sha256 {
        o["core-metadata"] = json!({ "sha256": sha256 });
    }
    o
}

fn file_link(f: &PackageFile) -> String {
    let mut attributes = String::new();
    if let Some(python) = &f.requires_python {
        attributes += &format!(" data-requires-python=\"{}\"", escape_html(python));
    }
    if f.yanked {
        attributes += &format!(" data-yanked=\"{}\"", escape_html(f.yanked_reason.as_deref().unwrap_or_default()));
    }
    if let Some(sha256) = &f.metadata_sha256 {
        attributes += &format!(" data-core-metadata=\"sha256={sha256}\"");
    }
    format!("<a href=\"{}#sha256={}\"{attributes}>{}</a><br>\n", file_url(f), f.sha256, escape_html(&f.name))
}

/// `GET …/simple/{name}/`: the files of a package.
async fn package(
    State(state): State<AppState>,
    ip: ClientIp,
    headers: HeaderMap,
    Path((id, name)): Path<(String, String)>,
) -> Result<Response, Refused> {
    let (p, _) = access(&state, &headers, ip, &id, ProjectAction::PullPackages).await?;
    let wanted = normalized(&name);
    if wanted != name {
        return Ok(moved(index_path(&id, Some(&wanted))));
    }
    let Some(k) = pdb::by_name(&state.db, p.id, PYPI, &wanted).await? else { return Err(Refused::not_found()) };
    let files = pdb::files(&state.db, k.id, None).await?;
    if wants_json(&headers) {
        let mut versions: Vec<&str> = files.iter().map(|f| f.version.as_str()).collect();
        versions.sort_unstable();
        versions.dedup();
        let files: Vec<Value> = files.iter().map(file_json).collect();
        let body = json!({ "meta": { "api-version": "1.1" }, "name": k.name, "versions": versions, "files": files });
        return Ok(answer(JSON_V1, body.to_string()));
    }
    Ok(html(&format!("Links for {}", k.display_name), &files.iter().map(file_link).collect::<String>()))
}

/// `GET …/files/{sha256}/{name}`, and `{name}.metadata`: a wheel's, read without the wheel.
async fn file(
    State(state): State<AppState>,
    ip: ClientIp,
    method: Method,
    headers: HeaderMap,
    Path((id, sha256, name)): Path<(String, String, String)>,
) -> Result<Response, Refused> {
    let (p, _) = access(&state, &headers, ip, &id, ProjectAction::PullPackages).await?;
    if let Some(wheel) = name.strip_suffix(".metadata") {
        let raw = pdb::file_metadata(&state.db, p.id, wheel, &sha256).await?.ok_or_else(Refused::not_found)?;
        let size = Some(raw.len() as u64);
        return Ok(services::uploads::safe_file(Body::from(raw), &name, size, false));
    }
    let f = pdb::stored(&state.db, p.id, PYPI, &name).await?.filter(|f| f.sha256 == sha256).ok_or_else(Refused::not_found)?;
    super::download(&state, &f, &method).await?.ok_or_else(Refused::not_found)
}

// ------------------------------------------------------------ publishing

/// `POST …/packages/pypi`: a file, as twine and uv send it.
async fn upload(State(state): State<AppState>, ip: ClientIp, Path(id): Path<String>, req: Request) -> Response {
    // a body is not shared between threads: nothing borrows the request while waiting
    let headers = req.headers().clone();
    match access(&state, &headers, ip, &id, ProjectAction::PushPackages).await {
        Ok((p, principal)) => {
            // apart from the request, which stops where it is once its sender leaves: the file would stay in the store
            let done = tokio::spawn(async move { receive(&state, &principal, &p, req).await });
            match done.await {
                Ok(done) => done.unwrap_or_else(IntoResponse::into_response),
                Err(e) => Refused::from(anyhow::Error::from(e)).into_response(),
            }
        }
        Err(refused) => {
            let mut chunks = req.into_body().into_data_stream();
            let left = Budget::new(MAX_DRAINED);
            drain(async { while chunks.next().await.is_some_and(|c| c.is_ok_and(|c| left.take(c.len()))) {} }).await;
            refused.into_response()
        }
    }
}

/// Read what a refused upload still sends, for a while.
async fn drain(rest: impl Future<Output = ()>) {
    let _ = tokio::time::timeout(std::time::Duration::from_secs(30), rest).await;
}

/// How many bytes may still come.
#[derive(Clone)]
struct Budget(Arc<AtomicU64>);

impl Budget {
    fn new(bytes: u64) -> Self {
        Budget(Arc::new(AtomicU64::new(bytes)))
    }
    fn set(&self, bytes: u64) {
        self.0.store(bytes, Ordering::Relaxed);
    }
    /// Whether these still fit.
    fn take(&self, bytes: usize) -> bool {
        self.0.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(bytes as u64)).is_ok()
    }
}

/// The form around the file, as far as it is checked against it.
#[derive(Default)]
struct Form {
    action: Option<String>,
    name: Option<String>,
    version: Option<String>,
    sha256: Option<String>,
}

/// The file sent.
struct Sent {
    name: String,
    size: u64,
    sha256: String,
    /// It is in the store; else its name was published already, with this sha256.
    stored: Result<(), String>,
}

async fn receive(state: &AppState, principal: &Principal, p: &Project, req: Request) -> Result<Response, Refused> {
    let (parts, body) = req.into_parts();
    let left = Budget::new(state.cfg.packages.max_file_bytes.saturating_add(MAX_FORM));
    let budget = left.clone();
    let body = body.into_data_stream().map(move |chunk| match chunk {
        Ok(c) if !budget.take(c.len()) => Err(axum::Error::new("too large")),
        chunk => chunk,
    });
    let req = Request::from_parts(parts, Body::from_stream(body));
    let mut form = Multipart::from_request(req, &()).await.map_err(|e| Refused::bad(format!("not an upload: {e}")))?;
    let key = format!("packages/{}/{}", p.id, hex::encode(rand::random::<[u8; 16]>()));
    let mut sent = None;
    let done = async {
        let form = read_form(state, p, &mut form, &key, &mut sent).await?;
        let sent = sent.as_ref().ok_or_else(|| Refused::bad("the form has no file (`content`)"))?;
        publish(state, principal, p, &form, sent, &key).await
    }
    .await;
    if done.is_err() {
        // its sender reads the answer once all is sent
        left.set(MAX_DRAINED);
        drain(async { while let Ok(Some(_)) = form.next_field().await {} }).await;
    }
    match done {
        Ok(Published::New) => {
            super::changed(state, p.id);
            Ok((StatusCode::CREATED, "Published\n").into_response())
        }
        // kept as it was: this copy goes
        done => {
            if sent.is_some_and(|s| s.stored.is_ok())
                && let Err(e) = state.blobs.delete(&key).await
            {
                tracing::warn!(key, error = %e, "a refused package's file not deleted");
            }
            match done? {
                Published::Taken { deleted: true } => {
                    Err(Refused::bad("File already exists: one of this name was published, then deleted. Publish another version."))
                }
                Published::Taken { .. } => Err(Refused::bad(
                    "File already exists, with other content: a published file is never replaced. Publish another version.",
                )),
                _ => Ok((StatusCode::OK, "Published already\n").into_response()),
            }
        }
    }
}

async fn read_form(state: &AppState, p: &Project, form: &mut Multipart, key: &str, sent: &mut Option<Sent>) -> Result<Form, Refused> {
    let broken = |e: axum::extract::multipart::MultipartError| Refused::bad(format!("the upload broke off: {e}"));
    let mut read = Form::default();
    while let Some(mut field) = form.next_field().await.map_err(broken)? {
        let slot = match field.name().unwrap_or_default() {
            "content" => {
                if sent.is_some() {
                    return Err(Refused::bad("one file at a time"));
                }
                let name = field.file_name().unwrap_or_default().to_string();
                // before it is stored: a name that cannot be taken
                python::file_name(&name).map_err(Refused::bad)?;
                let largest = state.cfg.packages.max_file_bytes;
                let mut hash = sha2::Sha256::new();
                // published already (a job run again): compared, not stored, so it takes no room
                if let Some(there) = pdb::stored(&state.db, p.id, PYPI, &name).await? {
                    let mut size = 0u64;
                    while let Some(chunk) = field.chunk().await.map_err(broken)? {
                        size = size.saturating_add(chunk.len() as u64);
                        hash.update(&chunk);
                    }
                    *sent = Some(Sent { name, size, sha256: hex::encode(hash.finalize()), stored: Err(there.sha256) });
                    continue;
                }
                let room = services::quotas::cap(state, p.id, largest).await?;
                let room = room.map_err(|full| Refused(StatusCode::PAYLOAD_TOO_LARGE, full))?;
                let size = crate::blob::stream_field_seen(&state.blobs, field, key, room, |chunk| hash.update(chunk)).await;
                let size = size.map_err(|e| match e {
                    StreamError::TooLarge if room < largest => {
                        Refused(StatusCode::PAYLOAD_TOO_LARGE, "the file is larger than what the storage quota leaves".into())
                    }
                    StreamError::TooLarge => Refused(StatusCode::PAYLOAD_TOO_LARGE, format!("files are limited to {} MB", room >> 20)),
                    StreamError::Interrupted(e) => Refused::bad(format!("the upload broke off: {e}")),
                    StreamError::Store(e) => e.into(),
                })?;
                *sent = Some(Sent { name, size, sha256: hex::encode(hash.finalize()), stored: Ok(()) });
                continue;
            }
            ":action" => &mut read.action,
            "name" => &mut read.name,
            "version" => &mut read.version,
            "sha256_digest" => &mut read.sha256,
            // the rest repeats the file's own metadata, read from the file
            _ => continue,
        };
        let mut text = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(broken)? {
            if text.len().saturating_add(chunk.len()) > MAX_FIELD {
                return Err(Refused::bad("a field of the form is too long"));
            }
            text.extend_from_slice(&chunk);
        }
        *slot = Some(String::from_utf8_lossy(&text).trim().to_string()).filter(|t| !t.is_empty());
    }
    Ok(read)
}

/// Check the file against its name and the form, then add it to its version.
async fn publish(state: &AppState, principal: &Principal, p: &Project, form: &Form, sent: &Sent, key: &str) -> Result<Published, Refused> {
    if form.action.as_deref().is_some_and(|a| a != "file_upload") {
        return Err(Refused::bad("only `file_upload` is taken here"));
    }
    if form.sha256.as_deref().is_some_and(|s| !s.eq_ignore_ascii_case(&sent.sha256)) {
        return Err(Refused::bad("the file is not the one its sha256 says: it changed on the way"));
    }
    if let Err(there) = &sent.stored {
        return Ok(if *there == sent.sha256 { Published::Same } else { Published::Taken { deleted: false } });
    }
    let named = python::file_name(&sent.name).map_err(Refused::bad)?;
    let raw = python::read(state, key, sent.size, named.kind, &named.package).await?.map_err(Refused::bad)?;
    let core = python::core(&raw).map_err(Refused::bad)?;
    let same = |what: &str, name: Option<&str>, version: Option<&pep440_rs::Version>| {
        if name.is_some_and(|n| normalized(n) != normalized(&core.name)) || version.is_some_and(|v| *v != core.version) {
            return Err(Refused::bad(format!("{what} and the metadata in the file ({} {}) do not agree", core.name, core.version)));
        }
        Ok(())
    };
    same("the file's name", Some(&named.package), Some(&named.version))?;
    let version = match form.version.as_deref() {
        Some(v) => Some(python::version(v).ok_or_else(|| Refused::bad("the form's version is not one (PEP 440)"))?),
        None => None,
    };
    same("the form", form.name.as_deref(), version.as_ref())?;

    let package = normalized(&core.name);
    let version = core.version.to_string();
    let wheel = named.kind == python::Kind::Wheel;
    let metadata_sha256 = wheel.then(|| hex::encode(sha2::Sha256::digest(&raw)));
    let described = pdb::Described {
        metadata: serde_json::to_value(&core.about).map_err(anyhow::Error::from)?,
        readme: core.readme,
        readme_type: core.readme_type,
    };
    let new = pdb::NewFile {
        project_id: p.id,
        format: PYPI,
        package: &package,
        display_name: &core.name,
        version: &version,
        version_key: &python::version_key(&core.version),
        described: &described,
        name: &sent.name,
        size: sent.size as i64,
        sha256: &sent.sha256,
        blob_key: key,
        requires_python: core.about.requires_python.as_deref(),
        metadata: wheel.then_some(&raw[..]),
        metadata_sha256: metadata_sha256.as_deref(),
        published_by: principal.user().map(|u| u.id),
        job_token: if let Principal::Job { token_id, .. } = principal { Some(*token_id) } else { None },
    };
    let mut tx = state.db.begin().await?;
    let done = pdb::publish(&mut tx, &new).await?;
    tx.commit().await?;
    if done == Published::New {
        metrics::counter!("forgust_uploaded_bytes_total").increment(sent.size);
        let details = json!({ "format": PYPI, "package": package, "version": version, "file": sent.name, "sha256": sent.sha256 });
        services::audit(state, principal, "package_published", Some(("project", p.id)), details, None).await;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_or_html() {
        let wants = |accept: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::ACCEPT, HeaderValue::from_str(accept).unwrap());
            wants_json(&h)
        };
        // pip's, uv's, a browser's, curl's
        assert!(wants("application/vnd.pypi.simple.v1+json, application/vnd.pypi.simple.v1+html; q=0.1, text/html; q=0.01"));
        assert!(wants("application/vnd.pypi.simple.v1+json, application/vnd.pypi.simple.v1+html;q=0.2, text/html;q=0.01"));
        assert!(!wants("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"));
        assert!(!wants("*/*"));
        assert!(!wants("text/html, application/vnd.pypi.simple.v1+json;q=0"));
        assert!(!wants_json(&HeaderMap::new()));
    }
}
