//! The container registry (ADR-0022): the OCI Distribution API at `/v2/`, with
//! GitLab's token flow at `/jwt/auth`.

use axum::Router;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use forgust_db::projects::Project;
use forgust_db::registry::{self as rdb, CleanupPolicy, RepositoryTags, Tag};
use forgust_oci::valid_digest;
use futures::{StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::auth::authz::{ProjectAction, can_project};
use crate::auth::{ClientIp, Principal};
use crate::error::ApiError;
use crate::state::AppState;

pub const SERVICE: &str = "container_registry";
const API_VERSION: &str = "registry/2.0";
/// Largest manifest accepted (Distribution's limit is 4 MB too).
const MAX_MANIFEST: usize = 4 << 20;

pub fn router() -> Router<AppState> {
    Router::new().route("/jwt/auth", get(token)).route("/v2/", any(base)).route("/v2", any(base)).route("/v2/{*rest}", any(dispatch))
}

// ------------------------------------------------------------------ errors

/// A registry error: `{"errors": [{"code", "message"}]}` with the status the spec asks for.
struct RegError {
    status: StatusCode,
    code: &'static str,
    message: String,
    /// Ask for credentials (with this scope) on 401.
    challenge: Option<String>,
}

impl RegError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        RegError { status, code, message: message.into(), challenge: None }
    }
    fn name_unknown() -> Self {
        RegError::new(StatusCode::NOT_FOUND, "NAME_UNKNOWN", "repository name not known to registry")
    }
    fn blob_unknown() -> Self {
        RegError::new(StatusCode::NOT_FOUND, "BLOB_UNKNOWN", "blob unknown to registry")
    }
    fn manifest_unknown() -> Self {
        RegError::new(StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN", "manifest unknown")
    }
    fn upload_unknown() -> Self {
        RegError::new(StatusCode::NOT_FOUND, "BLOB_UPLOAD_UNKNOWN", "blob upload unknown to registry")
    }
    fn unsupported() -> Self {
        RegError::new(StatusCode::METHOD_NOT_ALLOWED, "UNSUPPORTED", "the operation is unsupported")
    }
}

impl From<ApiError> for RegError {
    fn from(e: ApiError) -> Self {
        match e {
            ApiError::Unauthorized => RegError::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "authentication required"),
            ApiError::Forbidden(m) => RegError::new(StatusCode::FORBIDDEN, "DENIED", m),
            ApiError::NotFound => RegError::name_unknown(),
            ApiError::TooLarge(m) => RegError::new(StatusCode::PAYLOAD_TOO_LARGE, "SIZE_INVALID", m),
            ApiError::BadRequest(m) => RegError::new(StatusCode::BAD_REQUEST, "UNSUPPORTED", m),
            other => {
                tracing::error!(error = %other, "registry");
                RegError::new(StatusCode::INTERNAL_SERVER_ERROR, "UNKNOWN", "internal error")
            }
        }
    }
}

impl From<anyhow::Error> for RegError {
    fn from(e: anyhow::Error) -> Self {
        ApiError::Internal(e).into()
    }
}

impl From<sqlx::Error> for RegError {
    fn from(e: sqlx::Error) -> Self {
        ApiError::from(e).into()
    }
}

type RegResult<T> = Result<T, RegError>;

fn with_api_version(mut r: Response) -> Response {
    r.headers_mut().insert("Docker-Distribution-API-Version", HeaderValue::from_static(API_VERSION));
    r
}

fn error_response(state: &AppState, e: RegError) -> Response {
    let mut r = (e.status, axum::Json(json!({ "errors": [{ "code": e.code, "message": e.message, "detail": null }] }))).into_response();
    if e.status == StatusCode::UNAUTHORIZED {
        let mut v = format!("Bearer realm=\"{}/jwt/auth\",service=\"{SERVICE}\"", state.cfg.server.external_url);
        if let Some(scope) = &e.challenge {
            v.push_str(&format!(",scope=\"{scope}\""));
        }
        if let Ok(h) = HeaderValue::from_str(&v) {
            r.headers_mut().insert(header::WWW_AUTHENTICATE, h);
        }
    }
    with_api_version(r)
}

// ------------------------------------------------------------------ tokens

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Access {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    actions: Vec<String>,
}

/// The principal a token was given to: its kind and id as the audit log has
/// them, and the person it acts for.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Bearer {
    kind: String,
    id: Option<i64>,
    user: Option<i64>,
    /// The administrator signed in as that person.
    impersonator: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Claims {
    iss: String,
    aud: String,
    sub: String,
    /// The user the catalog is listed for (by id: a username can change hands).
    #[serde(default)]
    uid: Option<i64>,
    /// Signed in with an administrator's powers (a password, or a token made
    /// for them): the catalog then lists every project's images.
    #[serde(default)]
    admin: bool,
    /// Who it was given to, for the audit log and for who pushed a tag.
    #[serde(default)]
    by: Bearer,
    iat: i64,
    exp: i64,
    access: Vec<Access>,
}

/// A compact JWT signed with the server's link key (HS256 over a prefixed
/// input: only Forgust itself reads these tokens).
fn sign(state: &AppState, claims: &Claims) -> String {
    let head = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).expect("serializable"));
    let sig = state.secrets.sign(&format!("registry-jwt:{head}.{body}"));
    format!("{head}.{body}.{sig}")
}

fn verify(state: &AppState, token: &str) -> Option<Claims> {
    let mut it = token.split('.');
    let (head, body, sig) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() || !state.secrets.verify(&format!("registry-jwt:{head}.{body}"), sig) {
        return None;
    }
    let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body).ok()?).ok()?;
    (claims.aud == SERVICE && claims.exp > chrono::Utc::now().timestamp()).then_some(claims)
}

/// `group/project[/name...]` → the project and the image name below it.
async fn resolve(state: &AppState, name: &str) -> RegResult<Option<(Project, String)>> {
    if !valid_name(name) {
        return Ok(None);
    }
    let segments: Vec<&str> = name.split('/').collect();
    let mut conn = state.db.acquire().await?;
    let shortest = segments.len().saturating_sub(4).max(1);
    for k in (shortest..=segments.len()).rev() {
        let path = segments[..k].join("/");
        if let Some(hit) = forgust_db::routes::lookup(&mut conn, &path).await?
            && hit.source_type == "project"
            && !hit.redirected
            && let Some(p) = forgust_db::projects::find(&mut *conn, hit.source_id).await?
        {
            return Ok(Some((p, segments[k..].join("/"))));
        }
    }
    Ok(None)
}

/// The Distribution spec's repository name grammar (lower case components).
fn valid_name(name: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE
        .get_or_init(|| regex::Regex::new(r"^[a-z0-9]+(?:(?:\.|_|__|-+)[a-z0-9]+)*(?:/[a-z0-9]+(?:(?:\.|_|__|-+)[a-z0-9]+)*)*$").unwrap());
    name.len() <= 255 && re.is_match(name)
}

/// What a principal may do on a project's images.
async fn actions_for(state: &AppState, principal: &Principal, p: &Project) -> RegResult<Vec<String>> {
    let mut actions = Vec::new();
    let (pull, push) = match principal {
        Principal::DeployToken { token } => {
            let applies = token.project_id == Some(p.id) || token.namespace_id.is_some_and(|ns| p.traversal_ids.contains(&ns));
            let has = |s: &str| applies && token.scopes.iter().any(|x| x == s);
            (has("read_registry") || has("write_registry"), has("write_registry"))
        }
        Principal::Job { project_id, user, .. } => {
            let pull = can_project(state, principal, ProjectAction::ReadCode, p).await?;
            // a job pushes to its own project's images when its user may push
            let push = *project_id == p.id
                && (user.is_admin
                    || forgust_db::authz::project_level(&state.db, user.id, p.id).await?.unwrap_or(0) >= forgust_db::access::DEVELOPER);
            (pull, push)
        }
        _ => {
            let pull = can_project(state, principal, ProjectAction::ReadCode, p).await?;
            (pull, pull && can_project(state, principal, ProjectAction::Push, p).await?)
        }
    };
    if pull {
        actions.push("pull".to_string());
    }
    // archived: images stay readable, nothing is pushed or deleted
    if push && !p.archived() {
        actions.extend(["push".to_string(), "delete".to_string()]);
    }
    Ok(actions)
}

#[derive(Deserialize)]
struct TokenQuery {
    service: Option<String>,
}

/// `GET /jwt/auth?service=container_registry&scope=repository:<name>:pull,push`
async fn token(State(state): State<AppState>, Query(q): Query<TokenQuery>, ip: ClientIp, uri: Uri, headers: HeaderMap) -> Response {
    let result: RegResult<Response> = async {
        if q.service.as_deref().is_some_and(|s| s != SERVICE) {
            return Err(RegError::new(StatusCode::BAD_REQUEST, "UNSUPPORTED", "unknown service"));
        }
        let principal = crate::git_http::basic_principal(&state, &headers, ip).await.map_err(|_| {
            RegError::new(
                StatusCode::UNAUTHORIZED,
                "UNAUTHORIZED",
                "HTTP Basic: Access denied (use a personal access token when two-factor authentication is on)",
            )
        })?;
        // `scope` may come several times
        let scopes: Vec<String> = uri
            .query()
            .unwrap_or("")
            .split('&')
            .filter_map(|kv| kv.strip_prefix("scope="))
            .map(|v| percent_encoding::percent_decode_str(&v.replace('+', " ")).decode_utf8_lossy().into_owned())
            .collect();
        let mut access = Vec::new();
        for scope in scopes.iter().flat_map(|s| s.split(' ')).filter(|s| !s.is_empty()) {
            let mut parts = scope.splitn(3, ':');
            let (kind, name, wanted) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            if kind == "registry" && name == "catalog" {
                // a person, with a session or a token for API reads: not a CI job
                // or a deploy token (their reach is one project), not a narrow token
                if matches!(principal, Principal::User { .. }) && principal.has_scope("read_api") {
                    access.push(Access { kind: kind.into(), name: name.into(), actions: vec!["*".into()] });
                }
                continue;
            }
            if kind != "repository" {
                continue;
            }
            let Some((p, _)) = resolve(&state, name).await? else { continue };
            let allowed = actions_for(&state, &principal, &p).await?;
            let granted: Vec<String> = wanted
                .split(',')
                .flat_map(|a| if a == "*" { allowed.clone() } else { vec![a.to_string()] })
                .filter(|a| allowed.contains(a))
                .collect();
            // nothing granted says nothing: a repository the caller cannot see
            // answers as one that does not exist
            if granted.is_empty() {
                continue;
            }
            access.push(Access { kind: "repository".into(), name: name.into(), actions: granted });
        }
        let now = chrono::Utc::now().timestamp();
        let ttl = state.cfg.registry.token_ttl_secs as i64;
        let sub = match &principal {
            Principal::User { user, .. } | Principal::Job { user, .. } => user.username.clone(),
            Principal::DeployToken { token } => token.username.clone(),
            _ => String::new(),
        };
        let uid = match &principal {
            Principal::User { user, .. } => Some(user.id),
            _ => None,
        };
        let admin = principal.is_admin();
        let by = Bearer {
            kind: principal.kind().into(),
            id: principal.id(),
            user: principal.user().map(|u| u.id),
            impersonator: principal.impersonator(),
        };
        let claims = Claims { iss: "forgust".into(), aud: SERVICE.into(), sub, uid, admin, by, iat: now, exp: now + ttl, access };
        let t = sign(&state, &claims);
        let issued = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        Ok(axum::Json(json!({ "token": t, "access_token": t, "expires_in": ttl, "issued_at": issued })).into_response())
    }
    .await;
    result.unwrap_or_else(|e| error_response(&state, e))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

/// `GET /v2/`: 200 with a valid token, else the challenge.
async fn base(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.cfg.registry.enabled {
        return error_response(&state, RegError::new(StatusCode::NOT_FOUND, "UNSUPPORTED", "the container registry is off"));
    }
    match bearer(&headers).and_then(|t| verify(&state, t)) {
        Some(_) => with_api_version(axum::Json(json!({})).into_response()),
        None => error_response(&state, RegError::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "authentication required")),
    }
}

// ------------------------------------------------------------------ routing

enum Route {
    Manifest(String),
    Blob(String),
    UploadStart,
    Upload(String),
    Tags,
    Referrers(String),
}

/// `<name>/manifests/<ref>`, `<name>/blobs/uploads/[<id>]`, `<name>/blobs/<digest>`,
/// `<name>/tags/list`, `<name>/referrers/<digest>`.
fn parse(rest: &str) -> Option<(String, Route)> {
    let rest = rest.trim_end_matches('/');
    if let Some(name) = rest.strip_suffix("/tags/list") {
        return Some((name.into(), Route::Tags));
    }
    if let Some(name) = rest.strip_suffix("/blobs/uploads") {
        return Some((name.into(), Route::UploadStart));
    }
    if let Some((name, id)) = rest.rsplit_once("/blobs/uploads/") {
        return Some((name.into(), Route::Upload(id.into())));
    }
    if let Some((name, d)) = rest.rsplit_once("/blobs/") {
        return Some((name.into(), Route::Blob(d.into())));
    }
    if let Some((name, r)) = rest.rsplit_once("/manifests/") {
        return Some((name.into(), Route::Manifest(r.into())));
    }
    if let Some((name, d)) = rest.rsplit_once("/referrers/") {
        return Some((name.into(), Route::Referrers(d.into())));
    }
    None
}

pub(crate) fn blob_key(digest: &str) -> String {
    format!("registry/blobs/{}", digest.replace(':', "/"))
}

fn part_key(upload: uuid::Uuid, n: i32) -> String {
    format!("registry/uploads/{upload}/{n}")
}

/// The request's repository, checked against the token for `action`.
struct Target {
    project: Project,
    name: String,
    image: String,
    by: Bearer,
}

impl Target {
    /// Record what the token's holder deleted.
    async fn audit(&self, state: &AppState, action: &str, details: Value) {
        let details = crate::services::with_field(details, "impersonated_by", self.by.impersonator);
        // a token from before it said who it was given to
        let kind = if self.by.kind.is_empty() { "anonymous" } else { &self.by.kind };
        crate::services::write_audit(state, kind, self.by.id, action, Some(("project", self.project.id)), details, None).await;
    }
}

/// The project's images changed: its open pages read them again.
pub fn changed(state: &AppState, project_id: i64) {
    state.events.publish(crate::events::Event::Registry { project_id });
}

async fn authorize(state: &AppState, headers: &HeaderMap, name: &str, action: &str) -> RegResult<Target> {
    let challenge = |msg: &str| RegError {
        status: StatusCode::UNAUTHORIZED,
        code: "UNAUTHORIZED",
        message: msg.into(),
        challenge: Some(format!("repository:{name}:{}", if action == "pull" { "pull" } else { "pull,push" })),
    };
    let Some(claims) = bearer(headers).and_then(|t| verify(state, t)) else { return Err(challenge("authentication required")) };
    let granted = claims.access.iter().any(|a| a.kind == "repository" && a.name == name && a.actions.iter().any(|x| x == action));
    if !granted {
        // nothing to say about repositories one cannot read
        return Err(if claims.access.iter().any(|a| a.name == name && !a.actions.is_empty()) {
            RegError::new(StatusCode::FORBIDDEN, "DENIED", format!("requested access to the resource is denied ({action})"))
        } else {
            challenge("authentication required")
        });
    }
    let (project, image) = resolve(state, name).await?.ok_or_else(RegError::name_unknown)?;
    // a token issued before the project was archived
    if action != "pull" && project.archived() {
        return Err(RegError::new(StatusCode::FORBIDDEN, "DENIED", crate::auth::authz::ARCHIVED));
    }
    Ok(Target { project, name: name.into(), image, by: claims.by })
}

async fn dispatch(
    State(state): State<AppState>,
    axum::extract::Path(rest): axum::extract::Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if !state.cfg.registry.enabled {
        return error_response(&state, RegError::new(StatusCode::NOT_FOUND, "UNSUPPORTED", "the container registry is off"));
    }
    let result: RegResult<Response> = async {
        if rest == "_catalog" {
            return catalog(&state, &uri, &headers).await;
        }
        let (name, route) = parse(&rest).ok_or_else(|| RegError::new(StatusCode::NOT_FOUND, "NAME_UNKNOWN", "unknown endpoint"))?;
        let action = match (&method, &route) {
            (&Method::GET | &Method::HEAD, _) => "pull",
            (&Method::DELETE, Route::Manifest(_) | Route::Blob(_)) => "delete",
            _ => "push",
        };
        // Trivy's databases, mirrored: anyone pulls them, nobody pushes
        if let Some(k) = crate::services::vulnerability_dbs::served_at(&name) {
            if action != "pull" {
                return Err(mirror_read_only());
            }
            return mirrored(&state, k, route, method == Method::HEAD).await;
        }
        let t = authorize(&state, &headers, &name, action).await?;
        let head = method == Method::HEAD;
        match (method, route) {
            (Method::GET | Method::HEAD, Route::Manifest(r)) => get_manifest(&state, &t, &r, head).await,
            (Method::PUT, Route::Manifest(r)) => put_manifest(&state, &t, &r, &headers, body).await,
            (Method::DELETE, Route::Manifest(r)) => delete_manifest(&state, &t, &r).await,
            (Method::GET | Method::HEAD, Route::Blob(d)) => get_blob(&state, &t, &d, &headers, head).await,
            (Method::DELETE, Route::Blob(d)) => delete_blob(&state, &t, &d).await,
            (Method::POST, Route::UploadStart) => start_upload(&state, &t, &uri, &headers, body).await,
            (Method::GET, Route::Upload(id)) => upload_status(&state, &t, &id).await,
            (Method::PATCH, Route::Upload(id)) => patch_upload(&state, &t, &id, &headers, body).await,
            (Method::PUT, Route::Upload(id)) => finish_upload(&state, &t, &id, &uri, body).await,
            (Method::DELETE, Route::Upload(id)) => cancel_upload(&state, &t, &id).await,
            (Method::GET, Route::Tags) => list_tags(&state, &t, &uri).await,
            (Method::GET, Route::Referrers(d)) => referrers(&state, &t, &d, &uri).await,
            _ => Err(RegError::unsupported()),
        }
    }
    .await;
    match result {
        Ok(r) => with_api_version(r),
        Err(e) => error_response(&state, e),
    }
}

/// A mirrored vulnerability database: its manifest (by tag or digest) and
/// the blobs it names, or those of the copy before (pulls in flight).
async fn mirrored(state: &AppState, k: crate::services::vulnerability_dbs::Kind, route: Route, head: bool) -> RegResult<Response> {
    let m = forgust_db::mirrors::get(&state.db, k.name).await?;
    match route {
        Route::Manifest(r) => {
            let m = m.filter(|m| r == m.tag || r == m.digest).ok_or_else(RegError::manifest_unknown)?;
            Ok(manifest_response(&m.manifest, &m.media_type, &m.digest, head))
        }
        Route::Blob(d) => {
            let named = m.is_some_and(|m| m.blob_digests.contains(&d) || m.previous_blob_digests.contains(&d));
            if !named || !valid_digest(&d) {
                return Err(RegError::blob_unknown());
            }
            let key = crate::services::vulnerability_dbs::blob_key(&d);
            let (size, body) = if head {
                (state.blobs.size(&key).await?.ok_or_else(RegError::blob_unknown)?, Body::empty())
            } else {
                let (size, stream) = state.blobs.get(&key).await?.ok_or_else(RegError::blob_unknown)?;
                (size, Body::from_stream(stream))
            };
            Ok(blob_response(&d, size, body))
        }
        _ => Err(mirror_read_only()),
    }
}

fn mirror_read_only() -> RegError {
    RegError::new(StatusCode::FORBIDDEN, "DENIED", "the vulnerability database mirror is read-only")
}

async fn repository(state: &AppState, t: &Target) -> RegResult<Option<rdb::Repository>> {
    Ok(rdb::repository(&state.db, t.project.id, &t.image).await?)
}

fn loc(t: &Target, tail: &str) -> HeaderValue {
    HeaderValue::from_str(&format!("/v2/{}/{tail}", t.name)).unwrap_or(HeaderValue::from_static("/v2/"))
}

// ------------------------------------------------------------------ blobs

/// The one range of bytes a `Range` header asks for, of `size`: None to send
/// the whole (no range, several, or not one we read), Err past the end.
fn byte_range(headers: &HeaderMap, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(asked) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("bytes=")) else {
        return Ok(None);
    };
    let Some((from, to)) = asked.trim().split_once('-') else { return Ok(None) };
    let (start, end) = match (from.parse::<u64>(), to.parse::<u64>()) {
        (Ok(a), Ok(b)) if a <= b => (a, b.saturating_add(1).min(size)),
        (Ok(a), Err(_)) if to.is_empty() => (a, size),
        // the last n bytes
        (Err(_), Ok(n)) if from.is_empty() => (size.saturating_sub(n), size),
        _ => return Ok(None),
    };
    if start >= end { Err(()) } else { Ok(Some((start, end))) }
}

async fn get_blob(state: &AppState, t: &Target, digest: &str, headers: &HeaderMap, head: bool) -> RegResult<Response> {
    if !valid_digest(digest) {
        return Err(RegError::new(StatusCode::BAD_REQUEST, "DIGEST_INVALID", "invalid digest"));
    }
    let repo = repository(state, t).await?.ok_or_else(RegError::blob_unknown)?;
    let size = rdb::linked_blob(&state.db, repo.id, digest).await?.ok_or_else(RegError::blob_unknown)?;
    // a push that finds it here skips uploading it: it must still be here
    // when the push's manifest comes
    rdb::touch_link(&state.db, repo.id, digest).await?;
    // a pull cut short goes on from where it was
    if !head {
        match byte_range(headers, size as u64) {
            Ok(None) => {}
            Ok(Some((start, end))) => {
                let stream = state.blobs.get_range_stream(&blob_key(digest), start, end).await?;
                let mut r = blob_response(digest, end - start, Body::from_stream(stream));
                *r.status_mut() = StatusCode::PARTIAL_CONTENT;
                let range = format!("bytes {start}-{}/{size}", end - 1);
                r.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&range).expect("ascii"));
                return Ok(r);
            }
            Err(()) => {
                let mut r = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                r.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes */{size}")).expect("ascii"));
                return Ok(r);
            }
        }
    }
    let body = if head {
        Body::empty()
    } else {
        let Some((_, stream)) = state.blobs.get(&blob_key(digest)).await? else { return Err(RegError::blob_unknown()) };
        Body::from_stream(stream)
    };
    let mut r = blob_response(digest, size as u64, body);
    r.headers_mut().insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    Ok(r)
}

async fn delete_blob(state: &AppState, t: &Target, digest: &str) -> RegResult<Response> {
    let repo = repository(state, t).await?.ok_or_else(RegError::blob_unknown)?;
    if !rdb::unlink_blob(&state.db, repo.id, digest).await? {
        return Err(RegError::blob_unknown());
    }
    Ok(StatusCode::ACCEPTED.into_response())
}

#[derive(Deserialize, Default)]
struct UploadQuery {
    digest: Option<String>,
    mount: Option<String>,
    from: Option<String>,
}

fn upload_response(t: &Target, id: uuid::Uuid, size: i64) -> Response {
    let mut r = StatusCode::ACCEPTED.into_response();
    let h = r.headers_mut();
    h.insert(header::LOCATION, loc(t, &format!("blobs/uploads/{id}")));
    h.insert(header::RANGE, HeaderValue::from_str(&format!("0-{}", (size - 1).max(0))).expect("ascii"));
    h.insert("Docker-Upload-UUID", HeaderValue::from_str(&id.to_string()).expect("ascii"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
    r
}

fn created_blob(t: &Target, digest: &str) -> Response {
    let mut r = StatusCode::CREATED.into_response();
    r.headers_mut().insert(header::LOCATION, loc(t, &format!("blobs/{digest}")));
    r.headers_mut().insert("Docker-Content-Digest", HeaderValue::from_str(digest).expect("hex"));
    r.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
    r
}

/// `POST .../blobs/uploads/`: a new upload, a cross-repository mount, or a
/// whole blob in one request (`?digest=` with the body).
async fn start_upload(state: &AppState, t: &Target, uri: &Uri, headers: &HeaderMap, body: Body) -> RegResult<Response> {
    let q: UploadQuery = Query::try_from_uri(uri).map(|q| q.0).unwrap_or_default();
    // storage quota: nothing new once full, mounts included
    if let Some(r) = crate::services::quotas::room(state, t.project.id).await?.filter(|r| r.full()) {
        return Err(RegError::new(StatusCode::FORBIDDEN, "DENIED", r.message()));
    }
    let mounted = if let (Some(digest), Some(from)) = (&q.mount, &q.from)
        && valid_digest(digest)
        && let Ok(source) = authorize(state, headers, from, "pull").await
        && let Some(frepo) = rdb::repository(&state.db, source.project.id, &source.image).await?
        && rdb::linked_blob(&state.db, frepo.id, digest).await?.is_some()
    {
        Some(digest)
    } else {
        None
    };
    // the repository with the first thing in it: the sweep deletes empty ones
    let mut tx = state.db.begin().await?;
    let repo = rdb::ensure_repository(&mut *tx, t.project.id, &t.image).await?;
    if let Some(digest) = mounted {
        rdb::link_blob(&mut *tx, repo.id, digest).await?;
        tx.commit().await?;
        return Ok(created_blob(t, digest));
    }
    let id = uuid::Uuid::new_v4();
    rdb::create_upload(&mut *tx, id, repo.id).await?;
    tx.commit().await?;
    if let Some(digest) = q.digest {
        let upload = rdb::upload(&state.db, id, repo.id).await?.ok_or_else(RegError::upload_unknown)?;
        append(state, t.project.id, &upload, body).await?;
        return complete(state, t, id, repo.id, &digest).await;
    }
    Ok(upload_response(t, id, 0))
}

fn upload_id(id: &str) -> RegResult<uuid::Uuid> {
    uuid::Uuid::parse_str(id).map_err(|_| RegError::upload_unknown())
}

async fn upload_of(state: &AppState, t: &Target, id: &str) -> RegResult<rdb::Upload> {
    let repo = repository(state, t).await?.ok_or_else(RegError::upload_unknown)?;
    rdb::upload(&state.db, upload_id(id)?, repo.id).await?.ok_or_else(RegError::upload_unknown)
}

async fn upload_status(state: &AppState, t: &Target, id: &str) -> RegResult<Response> {
    let u = upload_of(state, t, id).await?;
    let mut r = upload_response(t, u.id, u.size);
    *r.status_mut() = StatusCode::NO_CONTENT;
    Ok(r)
}

/// Stream a request body into the upload's next part, hashing it.
async fn append(state: &AppState, project_id: i64, u: &rdb::Upload, body: Body) -> RegResult<i64> {
    let blob_limit = state.cfg.registry.max_blob_bytes;
    // what the quota leaves (the upload's earlier parts are not counted yet)
    let room = crate::services::quotas::room(state, project_id).await?;
    let limit = room.as_ref().map_or(blob_limit, |r| blob_limit.min(u.size.max(0) as u64 + r.left));
    let already = u.size.max(0) as u64;
    let (stream, hashed) = crate::blob::hashing(
        body.into_data_stream().map_err(std::io::Error::other).boxed(),
        Some(limit.saturating_sub(already)),
        "blob too large",
    );
    let key = part_key(u.id, u.parts);
    let written = match state.blobs.put_stream(&key, stream).await {
        Ok(n) => n as i64,
        Err(e) => {
            let _ = state.blobs.delete(&key).await;
            if already + hashed.bytes() > limit {
                if let Some(r) = room.filter(|_| limit < blob_limit) {
                    return Err(RegError::new(StatusCode::FORBIDDEN, "DENIED", r.message()));
                }
                return Err(RegError::new(StatusCode::PAYLOAD_TOO_LARGE, "SIZE_INVALID", format!("a blob can be at most {limit} bytes")));
            }
            return Err(e.into());
        }
    };
    if written == 0 {
        let _ = state.blobs.delete(&key).await;
        return Ok(u.size);
    }
    let digest = format!("sha256:{}", hashed.finish().0);
    if !rdb::add_upload_part(&state.db, u.id, u.size, written, &digest).await? {
        let _ = state.blobs.delete(&key).await;
        return Err(RegError::new(StatusCode::RANGE_NOT_SATISFIABLE, "BLOB_UPLOAD_INVALID", "the upload changed meanwhile"));
    }
    Ok(u.size + written)
}

/// `PATCH`: the next chunk (`Content-Range: <start>-<end>` must start at the upload's size).
async fn patch_upload(state: &AppState, t: &Target, id: &str, headers: &HeaderMap, body: Body) -> RegResult<Response> {
    let u = upload_of(state, t, id).await?;
    if let Some(range) = headers.get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()) {
        let start = range.trim_start_matches("bytes ").split('-').next().and_then(|s| s.parse::<i64>().ok());
        if start != Some(u.size) {
            let mut r = upload_response(t, u.id, u.size);
            *r.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            return Ok(r);
        }
    }
    let size = append(state, t.project.id, &u, body).await?;
    Ok(upload_response(t, u.id, size))
}

/// `PUT ...?digest=`: the last chunk (if any), then the blob is checked and stored.
async fn finish_upload(state: &AppState, t: &Target, id: &str, uri: &Uri, body: Body) -> RegResult<Response> {
    let q: UploadQuery = Query::try_from_uri(uri).map(|q| q.0).unwrap_or_default();
    let digest = q.digest.ok_or_else(|| RegError::new(StatusCode::BAD_REQUEST, "DIGEST_INVALID", "digest missing"))?;
    let u = upload_of(state, t, id).await?;
    append(state, t.project.id, &u, body).await?;
    complete(state, t, u.id, u.repository_id, &digest).await
}

async fn remove_parts(state: &AppState, id: uuid::Uuid, parts: i32) {
    for n in 0..parts {
        let _ = state.blobs.delete(&part_key(id, n)).await;
    }
}

/// Check the parts against `digest`, put the blob in place, link it.
async fn complete(state: &AppState, t: &Target, id: uuid::Uuid, repository_id: i64, digest: &str) -> RegResult<Response> {
    let u = rdb::upload(&state.db, id, repository_id).await?.ok_or_else(RegError::upload_unknown)?;
    let bad = |state: &AppState| {
        let state = state.clone();
        async move {
            remove_parts(&state, u.id, u.parts).await;
            let _ = rdb::delete_upload(&state.db, u.id).await;
            RegError::new(StatusCode::BAD_REQUEST, "DIGEST_INVALID", "provided digest did not match uploaded content")
        }
    };
    if !valid_digest(digest) {
        return Err(bad(state).await);
    }
    let key = blob_key(digest);
    // the content checked, ready to be the blob's file
    let ready = if u.parts == 1 && u.single_digest.as_deref() == Some(digest) {
        part_key(u.id, 0)
    } else {
        // several parts (or none): join them, hashing again
        let joined = format!("registry/uploads/{}/joined", u.id);
        let blobs = state.blobs.clone();
        let keys: Vec<String> = (0..u.parts).map(|n| part_key(u.id, n)).collect();
        let stream = futures::stream::iter(keys)
            .then(move |k| {
                let blobs = blobs.clone();
                async move {
                    match blobs.get(&k).await {
                        Ok(Some((_, s))) => Ok(s),
                        Ok(None) => Err(std::io::Error::other("a part is missing")),
                        Err(e) => Err(std::io::Error::other(e)),
                    }
                }
            })
            .try_flatten()
            .boxed();
        let (stream, hashed) = crate::blob::hashing(stream, None, "");
        state.blobs.put_stream(&joined, stream).await?;
        let got = format!("sha256:{}", hashed.finish().0);
        if got != digest {
            let _ = state.blobs.delete(&joined).await;
            return Err(bad(state).await);
        }
        remove_parts(state, u.id, u.parts).await;
        joined
    };
    // under the blob's lock: the deletion queue may be about to delete the
    // file of this same content (its row gone); it checks the row under the
    // same lock, so either it deletes first and the file is put back here, or
    // it finds the row again and keeps the file
    let mut tx = state.db.begin().await?;
    rdb::lock_blob(&mut tx, digest).await?;
    let exists = rdb::blob_exists(&mut *tx, digest).await?.is_some() && state.blobs.size(&key).await?.is_some();
    if exists {
        let _ = state.blobs.delete(&ready).await;
    } else {
        state.blobs.rename(&ready, &key).await?;
    }
    rdb::add_blob(&mut tx, repository_id, digest, u.size).await?;
    rdb::delete_upload(&mut *tx, u.id).await?;
    tx.commit().await?;
    Ok(created_blob(t, digest))
}

async fn cancel_upload(state: &AppState, t: &Target, id: &str) -> RegResult<Response> {
    let u = upload_of(state, t, id).await?;
    remove_parts(state, u.id, u.parts).await;
    rdb::delete_upload(&state.db, u.id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ------------------------------------------------------------------ manifests

const MANIFEST_TYPES: &[&str] = &[
    "application/vnd.docker.distribution.manifest.v2+json",
    "application/vnd.oci.image.manifest.v1+json",
    "application/vnd.docker.distribution.manifest.list.v2+json",
    "application/vnd.oci.image.index.v1+json",
];

fn is_index(media_type: &str) -> bool {
    media_type.ends_with("manifest.list.v2+json") || media_type.ends_with("image.index.v1+json")
}

fn valid_tag(tag: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9._-]{0,127}$").unwrap()).is_match(tag)
}

fn manifest_response(payload: &[u8], media_type: &str, digest: &str, head: bool) -> Response {
    let mut r = Response::new(if head { Body::empty() } else { Body::from(payload.to_vec()) });
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(media_type).unwrap_or(HeaderValue::from_static("application/json")));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(payload.len()));
    h.insert("Docker-Content-Digest", HeaderValue::from_str(digest).expect("hex"));
    h.insert(header::ETAG, HeaderValue::from_str(&format!("\"{digest}\"")).expect("hex"));
    r
}

/// A blob (its digest checked valid): immutable, so cached for good.
fn blob_response(digest: &str, size: u64, body: Body) -> Response {
    let mut r = Response::new(body);
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    h.insert("Docker-Content-Digest", HeaderValue::from_str(digest).expect("hex"));
    h.insert(header::ETAG, HeaderValue::from_str(&format!("\"{digest}\"")).expect("hex"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("max-age=31536000"));
    r
}

async fn find_manifest(state: &AppState, t: &Target, reference: &str) -> RegResult<rdb::Manifest> {
    let repo = repository(state, t).await?.ok_or_else(RegError::manifest_unknown)?;
    let m = if reference.starts_with("sha256:") {
        rdb::manifest(&state.db, repo.id, reference).await?
    } else {
        rdb::manifest_by_tag(&state.db, repo.id, reference).await?
    };
    m.ok_or_else(RegError::manifest_unknown)
}

async fn get_manifest(state: &AppState, t: &Target, reference: &str, head: bool) -> RegResult<Response> {
    let m = find_manifest(state, t, reference).await?;
    Ok(manifest_response(&m.payload, &m.media_type, &m.digest, head))
}

async fn put_manifest(state: &AppState, t: &Target, reference: &str, headers: &HeaderMap, body: Body) -> RegResult<Response> {
    let content_type =
        headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(|s| s.split(';').next().unwrap_or("").trim().to_string());
    let body = axum::body::to_bytes(body, MAX_MANIFEST)
        .await
        .map_err(|_| RegError::new(StatusCode::PAYLOAD_TOO_LARGE, "MANIFEST_INVALID", "manifest too large"))?;
    let invalid = |m: &str| RegError::new(StatusCode::BAD_REQUEST, "MANIFEST_INVALID", m.to_string());
    let doc: Value = serde_json::from_slice(&body).map_err(|_| invalid("manifest is not JSON"))?;
    let media_type = doc["mediaType"].as_str().map(str::to_string).or(content_type).unwrap_or_default();
    if !MANIFEST_TYPES.contains(&media_type.as_str()) {
        return Err(invalid(&format!("unsupported manifest type `{media_type}`")));
    }
    let digest = format!("sha256:{}", hex::encode(Sha256::digest(&body)));
    let is_tag = !reference.starts_with("sha256:");
    if is_tag && !valid_tag(reference) {
        return Err(RegError::new(StatusCode::BAD_REQUEST, "TAG_INVALID", "invalid tag"));
    }
    if !is_tag && reference != digest {
        return Err(RegError::new(StatusCode::BAD_REQUEST, "DIGEST_INVALID", "the manifest's digest does not match the reference"));
    }
    let repo = rdb::ensure_repository(&state.db, t.project.id, &t.image).await?;
    let digests_of = |v: &Value| -> Vec<String> {
        v.as_array().map(|a| a.iter().filter_map(|x| x["digest"].as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    let missing = |code, what: &str, d: &str| RegError::new(StatusCode::BAD_REQUEST, code, format!("{what} {d} is not in this repository"));
    let no_blob = |d: &str| missing("MANIFEST_BLOB_UNKNOWN", "blob", d);
    let no_manifest = |d: &str| missing("MANIFEST_UNKNOWN", "manifest", d);
    let (blob_digests, manifest_digests, total_size, listed) = if is_index(&media_type) {
        let children = digests_of(&doc["manifests"]);
        let known = rdb::manifests_of(&state.db, repo.id, &children).await?;
        if let Some(d) = children.iter().find(|c| !known.iter().any(|m| m.digest == **c)) {
            return Err(no_manifest(d));
        }
        let size = body.len() as i64 + known.iter().map(|m| m.total_size).sum::<i64>();
        (Vec::new(), children, size, known)
    } else {
        let mut blobs = Vec::new();
        if let Some(c) = doc["config"]["digest"].as_str() {
            blobs.push(c.to_string());
        }
        // foreign layers (with `urls`) are fetched from elsewhere by clients
        for l in doc["layers"].as_array().into_iter().flatten() {
            if l.get("urls").is_none()
                && let Some(d) = l["digest"].as_str()
            {
                blobs.push(d.to_string());
            }
        }
        blobs.sort();
        blobs.dedup();
        let linked = rdb::linked_of(&state.db, repo.id, &blobs).await?;
        if let Some(d) = blobs.iter().find(|b| !linked.contains(b)) {
            return Err(no_blob(d));
        }
        let size = body.len() as i64 + rdb::blob_sizes(&state.db, &blobs).await?;
        (blobs, Vec::new(), size, Vec::new())
    };
    let subject = doc["subject"]["digest"].as_str().map(str::to_string);
    let platforms = crate::services::images::platforms(state, repo.id, &doc, &listed).await;
    let mut tx = state.db.begin().await?;
    // checked above, held now: a garbage collection between the check and this
    // commit would otherwise leave the manifest naming deleted layers
    if let Some(d) = rdb::hold_links(&mut tx, repo.id, &blob_digests).await?.first() {
        return Err(no_blob(d));
    }
    if let Some(d) = rdb::hold_manifests(&mut tx, repo.id, &manifest_digests).await?.first() {
        return Err(no_manifest(d));
    }
    let id = rdb::put_manifest(
        &mut *tx,
        rdb::NewManifest {
            repository_id: repo.id,
            digest: &digest,
            media_type: &media_type,
            payload: &body,
            blob_digests: &blob_digests,
            manifest_digests: &manifest_digests,
            total_size,
            subject: subject.as_deref(),
            platforms: platforms.as_deref(),
        },
    )
    .await?;
    if is_tag {
        let by = rdb::Pusher { user_id: t.by.user, job_token_id: t.by.id.filter(|_| t.by.kind == "job") };
        rdb::set_tag(&mut *tx, repo.id, reference, id, by).await?;
    }
    tx.commit().await?;
    if is_tag {
        changed(state, t.project.id);
    }
    let mut r = StatusCode::CREATED.into_response();
    let h = r.headers_mut();
    h.insert(header::LOCATION, loc(t, &format!("manifests/{digest}")));
    h.insert("Docker-Content-Digest", HeaderValue::from_str(&digest).expect("hex"));
    if let Some(s) = subject
        && let Ok(v) = HeaderValue::from_str(&s)
    {
        h.insert("OCI-Subject", v);
    }
    Ok(r)
}

async fn delete_manifest(state: &AppState, t: &Target, reference: &str) -> RegResult<Response> {
    let repo = repository(state, t).await?.ok_or_else(RegError::manifest_unknown)?;
    let by_digest = reference.starts_with("sha256:");
    let (done, action, what) = if by_digest {
        (rdb::delete_manifest(&state.db, repo.id, reference).await?, "registry_manifest_deleted", "digest")
    } else {
        (rdb::delete_tag(&state.db, repo.id, reference).await?, "registry_tag_deleted", "tag")
    };
    if !done {
        return Err(RegError::manifest_unknown());
    }
    t.audit(state, action, json!({ "repository": repo.name, what: reference })).await;
    changed(state, t.project.id);
    Ok(StatusCode::ACCEPTED.into_response())
}

// ------------------------------------------------------------------ tags, referrers, catalog

#[derive(Deserialize, Default)]
struct Page {
    n: Option<i64>,
    last: Option<String>,
}

async fn list_tags(state: &AppState, t: &Target, uri: &Uri) -> RegResult<Response> {
    let q: Page = Query::try_from_uri(uri).map(|q| q.0).unwrap_or_default();
    let n = q.n.unwrap_or(1000).clamp(1, 10_000);
    let repo = repository(state, t).await?.ok_or_else(RegError::name_unknown)?;
    let tags = rdb::tags(&state.db, repo.id, q.last.as_deref().unwrap_or(""), n + 1).await?;
    let more = tags.len() as i64 > n;
    let names: Vec<&str> = tags.iter().take(n as usize).map(|t| t.name.as_str()).collect();
    let mut r = axum::Json(json!({ "name": t.name, "tags": names })).into_response();
    if more && let Some(last) = names.last() {
        let link = format!("</v2/{}/tags/list?n={n}&last={last}>; rel=\"next\"", t.name);
        if let Ok(v) = HeaderValue::from_str(&link) {
            r.headers_mut().insert(header::LINK, v);
        }
    }
    Ok(r)
}

#[derive(Deserialize, Default)]
struct ReferrersQuery {
    #[serde(rename = "artifactType")]
    artifact_type: Option<String>,
}

/// What refers to a manifest (signatures, SBOMs): an empty index when nothing
/// does, never a 404 (the spec's sign of a registry without this API).
async fn referrers(state: &AppState, t: &Target, digest: &str, uri: &Uri) -> RegResult<Response> {
    if !valid_digest(digest) {
        return Err(RegError::new(StatusCode::BAD_REQUEST, "DIGEST_INVALID", "invalid digest"));
    }
    let wanted = Query::<ReferrersQuery>::try_from_uri(uri).map(|q| q.0).unwrap_or_default().artifact_type;
    let list = match repository(state, t).await? {
        Some(repo) => rdb::referrers(&state.db, repo.id, digest).await?,
        None => Vec::new(),
    };
    let manifests: Vec<Value> = list
        .iter()
        .map(|m| {
            let doc: Value = serde_json::from_slice(&m.payload).unwrap_or_default();
            let mut d = json!({ "mediaType": m.media_type, "digest": m.digest, "size": m.payload.len() });
            if let Some(a) = doc.get("artifactType").or_else(|| doc["config"].get("mediaType")) {
                d["artifactType"] = a.clone();
            }
            if let Some(a) = doc.get("annotations") {
                d["annotations"] = a.clone();
            }
            d
        })
        .filter(|d| wanted.as_ref().is_none_or(|w| d["artifactType"].as_str() == Some(w)))
        .collect();
    let mut r = axum::Json(json!({ "schemaVersion": 2, "mediaType": "application/vnd.oci.image.index.v1+json", "manifests": manifests }))
        .into_response();
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/vnd.oci.image.index.v1+json"));
    if wanted.is_some() {
        r.headers_mut().insert("OCI-Filters-Applied", HeaderValue::from_static("artifactType"));
    }
    Ok(r)
}

/// `GET /v2/_catalog`: the repositories the token's owner can pull (a
/// `registry:catalog:*` token), in name order.
async fn catalog(state: &AppState, uri: &Uri, headers: &HeaderMap) -> RegResult<Response> {
    let Some(claims) = bearer(headers).and_then(|t| verify(state, t)) else {
        return Err(RegError {
            challenge: Some("registry:catalog:*".into()),
            ..RegError::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "authentication required")
        });
    };
    if !claims.access.iter().any(|a| a.kind == "registry" && a.name == "catalog") {
        return Err(RegError::new(StatusCode::FORBIDDEN, "DENIED", "requested access to the resource is denied"));
    }
    let q: Page = Query::try_from_uri(uri).map(|q| q.0).unwrap_or_default();
    let n = q.n.unwrap_or(100).clamp(1, 1000) as usize;
    let user = match claims.uid {
        Some(id) => forgust_db::users::find(&state.db, id).await?.filter(|u| u.is_active()),
        None => None,
    };
    // a token without an administrator's powers lists what its user is a member of
    let scopes = (!claims.admin).then(|| vec!["read_api".to_string()]);
    let principal = user.map(|u| Principal::User { user: u, scopes }).unwrap_or(Principal::Anonymous);
    let last = q.last.unwrap_or_default();
    // in the names' own order: a page goes on from the last name of the one before
    let mut all: Vec<(String, i64)> = rdb::all_repositories(&state.db, 100_000)
        .await?
        .into_iter()
        .map(|(repo, path)| {
            let path = path.to_ascii_lowercase();
            (if repo.name.is_empty() { path } else { format!("{path}/{}", repo.name) }, repo.project_id)
        })
        .filter(|(name, _)| *name > last)
        .collect();
    all.sort();
    let mut readable = std::collections::HashMap::new();
    let mut names = Vec::new();
    for (name, project_id) in all {
        let may = match readable.get(&project_id) {
            Some(may) => *may,
            None => {
                let may = match forgust_db::projects::find(&state.db, project_id).await? {
                    Some(p) => can_project(state, &principal, ProjectAction::ReadCode, &p).await?,
                    None => false,
                };
                readable.insert(project_id, may);
                may
            }
        };
        if may {
            names.push(name);
            // one more than the page: there is a next one
            if names.len() > n {
                break;
            }
        }
    }
    let more = names.len() > n;
    names.truncate(n);
    let mut r = axum::Json(json!({ "repositories": names })).into_response();
    if more
        && let Some(last) = names.last()
        && let Ok(v) = HeaderValue::from_str(&format!("</v2/_catalog?n={n}&last={}>; rel=\"next\"", crate::blob::encode_segment(last)))
    {
        r.headers_mut().insert(header::LINK, v);
    }
    Ok(r)
}

// ------------------------------------------------------------------ for the rest of Forgust

/// `host[:port]` of the registry (`CI_REGISTRY`).
pub fn host(state: &AppState) -> String {
    let u = url::Url::parse(&state.cfg.server.external_url).ok();
    match u.as_ref().and_then(|u| u.host_str().map(|h| (h.to_string(), u.port()))) {
        Some((h, Some(p))) => format!("{h}:{p}"),
        Some((h, None)) => h,
        None => "localhost".into(),
    }
}

/// `CI_REGISTRY_IMAGE` of a project.
pub fn image_of(state: &AppState, full_path: &str) -> String {
    format!("{}/{}", host(state), full_path.to_ascii_lowercase())
}

/// What to pull of one of a project's images: `host/group/project[/name]`.
pub fn location(state: &AppState, full_path: &str, name: &str) -> String {
    let image = image_of(state, full_path);
    if name.is_empty() { image } else { format!("{image}/{name}") }
}

/// Where the images of a project are, or start with for a group's; none while the registry is off.
pub fn address(state: &AppState, full_path: &str) -> Option<crate::api::dto::RegistryAddress> {
    state.cfg.registry.enabled.then(|| crate::api::dto::RegistryAddress { host: host(state), image: image_of(state, full_path) })
}

/// The digest `repository:tag` (or `@digest`) of this registry points at,
/// for a pipeline `user` runs: None when there is no such image, or the user
/// can't pull it (which says nothing about a private project).
pub async fn pinned_digest(
    state: &AppState,
    user: Option<&forgust_db::users::User>,
    image: &forgust_oci::ImageRef,
) -> anyhow::Result<Option<String>> {
    let Some((project, name)) = resolve(state, &image.repository).await.map_err(|e| anyhow::anyhow!("{}", e.message))? else {
        return Ok(None);
    };
    let principal = match user {
        Some(u) => Principal::member(u.clone()),
        None => Principal::Anonymous,
    };
    if !can_project(state, &principal, ProjectAction::ReadCode, &project).await? {
        return Ok(None);
    }
    let Some(repo) = rdb::repository(&state.db, project.id, &name).await? else { return Ok(None) };
    let m = match &image.digest {
        Some(d) => rdb::manifest(&state.db, repo.id, d).await?,
        None => rdb::manifest_by_tag(&state.db, repo.id, image.reference()).await?,
    };
    Ok(m.map(|m| m.digest))
}

/// The registry's periodic work (with the CI sweep): stale uploads, cleanup
/// policies, then garbage collection.
pub async fn sweep(state: &AppState) -> anyhow::Result<()> {
    for (id, parts) in rdb::stale_uploads(&state.db).await? {
        remove_parts(state, id, parts).await;
        rdb::delete_upload(&state.db, id).await?;
    }
    for project_id in rdb::due_cleanups(&state.db).await? {
        if let Err(e) = cleanup(state, project_id, None).await {
            tracing::warn!(project_id, error = %e, "registry cleanup policy");
        }
    }
    let manifests = rdb::delete_dangling_manifests(&state.db).await?;
    let mut tx = state.db.begin().await?;
    let blobs = rdb::delete_unreferenced_blobs(&mut tx).await?;
    tx.commit().await?;
    let mut tx = state.db.begin().await?;
    rdb::delete_empty_repositories(&mut tx).await?;
    tx.commit().await?;
    if manifests + blobs > 0 {
        tracing::info!(manifests, blobs, "registry garbage collected");
    }
    Ok(())
}

/// A cleanup policy's tag pattern, matched against whole tag names. Maintainers
/// write these: GitLab's 255-character cap, and the same compiled-size limit
/// as push rules (the `regex` crate matches in linear time).
pub const MAX_TAG_PATTERN: usize = 255;
pub fn tag_pattern(r: &str) -> Result<regex::Regex, String> {
    if r.chars().count() > MAX_TAG_PATTERN {
        return Err(format!("longer than {MAX_TAG_PATTERN} characters"));
    }
    regex::RegexBuilder::new(&format!("^(?:{r})$")).size_limit(1 << 20).build().map_err(|e| e.to_string())
}

/// A cleanup policy ready to be applied, GitLab's way: of an image's tags take
/// the ones `name_regex` matches, minus `latest` and those `name_regex_keep`
/// matches; keep the newest `keep_n` of them; remove the rest that are older
/// than `older_than_days`.
struct CleanupRules {
    remove: regex::Regex,
    keep: Option<regex::Regex>,
    keep_n: usize,
    /// None: an age no date reaches, nothing is that old.
    cutoff: Option<DateTime<Utc>>,
}

impl CleanupRules {
    /// An error when a pattern can't be read: nothing may then be removed.
    fn of(policy: &CleanupPolicy, now: DateTime<Utc>) -> Result<Self, String> {
        Ok(CleanupRules {
            remove: tag_pattern(&policy.name_regex)?,
            keep: if policy.name_regex_keep.is_empty() { None } else { Some(tag_pattern(&policy.name_regex_keep)?) },
            keep_n: policy.keep_n.unwrap_or(0).max(0) as usize,
            cutoff: match policy.older_than_days {
                Some(d) => chrono::Duration::try_days(d.into()).and_then(|d| now.checked_sub_signed(d)),
                None => Some(now),
            },
        })
    }

    fn to_remove(&self, mut tags: Vec<Tag>) -> Vec<Tag> {
        let Some(cutoff) = self.cutoff else { return Vec::new() };
        tags.retain(|t| t.name != "latest" && self.remove.is_match(&t.name) && !self.keep.as_ref().is_some_and(|k| k.is_match(&t.name)));
        tags.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
        tags.into_iter().skip(self.keep_n).filter(|t| t.updated_at <= cutoff).collect()
    }
}

/// What a cleanup policy would do now to a project's images.
pub struct CleanupPlan {
    /// All their tags.
    pub tags_count: usize,
    /// Of each image, the tags that go.
    pub remove: Vec<RepositoryTags>,
}

pub async fn cleanup_plan(state: &AppState, project_id: i64, policy: &CleanupPolicy) -> anyhow::Result<CleanupPlan> {
    let rules = CleanupRules::of(policy, Utc::now()).map_err(anyhow::Error::msg)?;
    let mut remove = rdb::project_tags(&state.db, project_id).await?;
    let tags_count = remove.iter().map(|r| r.tags.len()).sum();
    for r in &mut remove {
        r.tags = rules.to_remove(std::mem::take(&mut r.tags));
    }
    Ok(CleanupPlan { tags_count, remove })
}

/// Apply a project's cleanup policy, for `by` or on its own (the sweep): how
/// many tags went. What went is always announced and recorded.
pub async fn cleanup(state: &AppState, project_id: i64, by: Option<&Principal>) -> anyhow::Result<usize> {
    let policy = rdb::cleanup_policy(&state.db, project_id).await?;
    let plan = cleanup_plan(state, project_id, &policy).await?;
    // `image:tag`, `:tag` for the project's own image
    let mut removed = Vec::new();
    // all or nothing
    let mut tx = state.db.begin().await?;
    for r in plan.remove {
        for batch in r.tags.chunks(1000) {
            let gone = rdb::delete_unmoved_tags(&mut *tx, r.repository_id, batch).await?;
            removed.extend(gone.into_iter().map(|t| format!("{}:{t}", r.repository)));
        }
    }
    tx.commit().await?;
    if removed.is_empty() {
        return Ok(0);
    }
    changed(state, project_id);
    // how many, and the first hundred
    let details = json!({ "removed": removed.len(), "tags": removed.iter().take(100).collect::<Vec<_>>() });
    let target = Some(("project", project_id));
    match by {
        Some(p) => crate::services::audit(state, p, "registry_cleanup", target, details, None).await,
        None => crate::services::write_audit(state, "system", None, "registry_cleanup", target, details, None).await,
    }
    Ok(removed.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_routes() {
        assert!(valid_name("acme/platform/api"));
        assert!(valid_name("acme/api/web-app/v1.2"));
        assert!(!valid_name("Acme/api"));
        assert!(!valid_name("acme//api"));
        assert!(!valid_name("acme/-api"));
        assert!(matches!(parse("a/b/manifests/latest"), Some((n, Route::Manifest(r))) if n == "a/b" && r == "latest"));
        assert!(matches!(parse("a/b/blobs/uploads/"), Some((n, Route::UploadStart)) if n == "a/b"));
        assert!(matches!(parse("a/blobs/uploads/x-y"), Some((n, Route::Upload(i))) if n == "a" && i == "x-y"));
        assert!(matches!(parse("a/b/c/blobs/sha256:00"), Some((n, Route::Blob(d))) if n == "a/b/c" && d == "sha256:00"));
        assert!(matches!(parse("a/b/tags/list"), Some((n, Route::Tags)) if n == "a/b"));
        assert!(valid_digest(&format!("sha256:{}", "a".repeat(64))));
        assert!(!valid_digest(&format!("sha256:{}", "A".repeat(64))));
        assert!(valid_tag("v1.2.3-rc_1") && !valid_tag(".hidden") && !valid_tag(&"x".repeat(129)));
    }
    #[test]
    fn ranges_of_a_blob() {
        let range = |v: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::RANGE, HeaderValue::from_str(v).unwrap());
            byte_range(&h, 10)
        };
        assert_eq!(byte_range(&HeaderMap::new(), 10), Ok(None));
        assert_eq!(range("bytes=0-3"), Ok(Some((0, 4))));
        assert_eq!(range("bytes=4-"), Ok(Some((4, 10))));
        assert_eq!(range("bytes=4-99"), Ok(Some((4, 10))));
        assert_eq!(range("bytes=-3"), Ok(Some((7, 10))));
        assert_eq!(range("bytes=10-"), Err(()));
        assert_eq!(range("bytes=0-1,3-4"), Ok(None), "several: the whole");
        assert_eq!(range("lines=1-2"), Ok(None));
    }

    #[test]
    fn what_a_cleanup_removes() {
        let now = chrono::Utc::now();
        // v1 is 40 days old, v2 30, v3 20, v4 10; latest and stable are older
        let tags = || {
            [("v1", 40), ("v2", 30), ("v3", 20), ("v4", 10), ("latest", 90), ("stable", 90)]
                .map(|(name, days)| Tag { name: name.into(), updated_at: now - chrono::Duration::days(days) })
                .to_vec()
        };
        let policy = |keep_n, older_than_days, keep: &str| CleanupPolicy {
            enabled: true,
            keep_n,
            older_than_days,
            name_regex: ".*".into(),
            name_regex_keep: keep.into(),
        };
        let gone =
            |p: &CleanupPolicy| CleanupRules::of(p, now).map(|r| r.to_remove(tags()).into_iter().map(|t| t.name).collect::<Vec<_>>());
        assert_eq!(gone(&policy(Some(1), Some(25), "stable")).unwrap(), ["v2", "v1"]);
        assert_eq!(gone(&policy(Some(3), Some(25), "stable")).unwrap(), ["v1"]);
        assert_eq!(gone(&policy(None, None, "")).unwrap(), ["v4", "v3", "v2", "v1", "stable"], "latest always stays");
        assert!(gone(&policy(None, Some(i32::MAX), "")).unwrap().is_empty());
        // a pattern of what to keep that can't be read must not count as "keep nothing"
        assert!(gone(&policy(None, None, "(")).is_err());
    }
}
