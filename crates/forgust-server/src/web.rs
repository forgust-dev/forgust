//! Static web app and the non-API URLs the browser hits directly.

use axum::body::Body;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use tower::ServiceExt;
use tower_http::services::ServeDir;

use crate::api::project_for;
use crate::auth::Viewer;
use crate::auth::authz::ProjectAction;
use crate::error::ApiError;
use crate::state::AppState;

/// The JSON schema of `.forgust/workflows`, for editors: public, and read from any site.
pub async fn workflow_schema() -> Response {
    let headers = [
        (header::CONTENT_TYPE, "application/schema+json"),
        (header::CACHE_CONTROL, "public, max-age=3600"),
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
    ];
    (headers, forgust_workflows::SCHEMA).into_response()
}

/// Everything that is not `/api`, `/health` or `/metrics`.
pub async fn fallback(State(state): State<AppState>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    if let Some((repo, route)) = crate::git_http::parse_git_path(&path) {
        return crate::git_http::handle(state, repo, route, req).await;
    }
    // project uploads: /-/project/<id>/uploads/<secret>/<name>
    if let Some(rest) = path.strip_prefix("/-/project/") {
        let parts: Vec<&str> = rest.splitn(4, '/').collect();
        if let [id, "uploads", secret, name] = parts[..] {
            let (id, secret, name) = (id.to_string(), secret.to_string(), percent_decode(name));
            return match upload(&state, req, &id, &secret, &name).await {
                Ok(r) => r,
                Err(e) => e.into_response(),
            };
        }
    }
    // GitLab's form of the same: /<project>/-/uploads/<secret>/<name>
    if let Some((project_path, rest)) = path.trim_start_matches('/').split_once("/-/uploads/")
        && let Some((secret, name)) = rest.split_once('/')
    {
        let (project_path, secret, name) = (project_path.to_string(), secret.to_string(), percent_decode(name));
        return match upload(&state, req, &project_path, &secret, &name).await {
            Ok(r) => r,
            Err(e) => e.into_response(),
        };
    }
    // release assets: /<project>/-/releases/<tag, encoded>/downloads/<path>
    if let Some((project_path, rest)) = path.trim_start_matches('/').split_once("/-/releases/")
        && let Some((tag, asset)) = rest.split_once("/downloads/")
    {
        let (project_path, tag, asset) = (project_path.to_string(), percent_decode(tag), percent_decode(asset));
        return match release_asset(&state, req, &project_path, &tag, &asset).await {
            Ok(r) => r,
            Err(e) => e.into_response(),
        };
    }
    // Markdown images from other sites: /-/image/<signature>/<base64url of the URL>
    if let Some(rest) = path.strip_prefix("/-/image/")
        && let Some((sig, encoded)) = rest.split_once('/')
    {
        let (sig, encoded) = (sig.to_string(), encoded.to_string());
        return proxied_image(&state, &sig, &encoded).await;
    }
    // GitLab's badges: /<project>/badges/<ref>/coverage.svg and pipeline.svg (or
    // /-/badges/); not a project's page (a file of that name under /-/blob/ is the file)
    let badge = |file, kind| Some((path.trim_start_matches('/').strip_suffix(file)?, kind));
    if let Some((rest, kind)) = badge("/coverage.svg", Badge::Coverage).or_else(|| badge("/pipeline.svg", Badge::Pipeline))
        && let readings = badge_candidates(rest)
        && !readings.is_empty()
    {
        let readings: Vec<(String, String)> = readings.into_iter().map(|(p, r)| (p.to_string(), percent_decode(r))).collect();
        return match project_badge(&state, req, readings, kind).await {
            Ok(r) => r,
            Err(e) => e.into_response(),
        };
    }
    if let Some((project_path, rest)) = path.trim_start_matches('/').split_once("/-/raw/") {
        let (project_path, rest) = (project_path.to_string(), percent_decode(rest));
        return match raw(&state, req, &project_path, &rest).await {
            Ok(r) => r,
            Err(e) => e.into_response(),
        };
    }
    // an API address no route knows: an error a script or a GitLab client reads, as GitLab's,
    // not the app's page (`api` is a reserved path: no group or user has it)
    if path == "/api" || path.starts_with("/api/") {
        return no_such_api();
    }
    spa(state, req).await
}

pub(crate) fn no_such_api() -> Response {
    (StatusCode::NOT_FOUND, axum::Json(serde_json::json!({ "message": "404 Not Found" }))).into_response()
}

fn percent_decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()
}

async fn raw(state: &AppState, req: Request, project_path: &str, rest: &str) -> Result<Response, ApiError> {
    let (mut parts, _) = req.into_parts();
    let Viewer(v) = Viewer::from_request_parts(&mut parts, state).await?;
    let p = project_for(state, &v, project_path, ProjectAction::ReadCode).await?;
    let resolved = crate::api::repo::split_ref(state, &p, rest).await?;
    crate::api::repo::raw_response(state, &p, &resolved.commit, &resolved.path).await
}

#[derive(Clone, Copy)]
enum Badge {
    Coverage,
    Pipeline,
}

/// The badge's options, as GitLab's: strings, so that one that does not parse
/// is left out on its own.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct BadgeQuery {
    /// One job's coverage instead of the pipeline's average.
    job: Option<String>,
    /// One workflow's status (its name, or its file's) instead of the commit's.
    workflow: Option<String>,
    key_text: Option<String>,
    key_width: Option<String>,
    min_good: Option<String>,
    min_acceptable: Option<String>,
    min_medium: Option<String>,
}

/// The ways to read `<project>/badges/<ref>` (or `<project>/-/badges/<ref>`):
/// (project path, ref). A group may be called `badges` and a ref may hold
/// slashes; a project's path has no `-` segment (what follows one is a page of
/// it, such as a file under `/-/blob/`).
fn badge_candidates(rest: &str) -> Vec<(&str, &str)> {
    // every `/` that starts `/badges/` (a project named `badges` overlaps it)
    rest.match_indices('/')
        .filter(|(at, _)| rest[*at..].starts_with("/badges/"))
        .filter_map(|(at, _)| {
            let project_path = rest[..at].strip_suffix("/-").unwrap_or(&rest[..at]);
            let git_ref = &rest[at + "/badges/".len()..];
            (!project_path.is_empty() && !git_ref.is_empty() && !project_path.split('/').any(|s| s == "-"))
                .then_some((project_path, git_ref))
        })
        .collect()
}

/// The badge of the longest reading that names a project the viewer may read
/// (the longest project path wins, as for Pages).
async fn project_badge(state: &AppState, req: Request, readings: Vec<(String, String)>, kind: Badge) -> Result<Response, ApiError> {
    let (mut parts, _) = req.into_parts();
    let Viewer(v) = Viewer::from_request_parts(&mut parts, state).await?;
    let q: BadgeQuery = axum::extract::Query::try_from_uri(&parts.uri).map(|q| q.0).unwrap_or_default();
    let mut found = None;
    for (project_path, git_ref) in readings.into_iter().rev() {
        match project_for(state, &v, &project_path, ProjectAction::ReadCode).await {
            Ok(p) => {
                found = Some((p, git_ref));
                break;
            }
            Err(ApiError::NotFound) => continue,
            Err(e) => return Err(e),
        }
    }
    let (p, git_ref) = found.ok_or(ApiError::NotFound)?;
    let svg = match kind {
        Badge::Coverage => coverage_svg(&q, forgust_db::ci::badge_coverage(&state.db, p.id, &git_ref, q.job.as_deref()).await?),
        Badge::Pipeline => {
            let workflow = q.workflow.as_deref().filter(|w| !w.is_empty());
            pipeline_svg(&q, workflow, forgust_db::ci::badge_status(&state.db, p.id, &git_ref, workflow).await?.as_deref())
        }
    };
    let mut r = Response::new(Body::from(svg));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/svg+xml"));
    // it changes with each pipeline: never kept, as GitLab
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"));
    Ok(r)
}

/// The coverage, on a color by its thresholds (95, 90 and 75 % by default), or `unknown`.
fn coverage_svg(q: &BadgeQuery, coverage: Option<f64>) -> String {
    let min =
        |v: &Option<String>, default: f64| v.as_deref().and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(default);
    let (value, color) = match coverage {
        None => ("unknown".to_string(), "#9f9f9f"),
        Some(c) => {
            let color = if c >= min(&q.min_good, 95.0) {
                "#4c1"
            } else if c >= min(&q.min_acceptable, 90.0) {
                "#a3c51c"
            } else if c >= min(&q.min_medium, 75.0) {
                "#dfb317"
            } else {
                "#e05d44"
            };
            (format!("{c:.2}%"), color)
        }
    };
    badge_svg(q, ("coverage", Some(62)), (&value, 54), color)
}

/// What a branch's pipelines, or a workflow's, say; `unknown` without one.
fn pipeline_svg(q: &BadgeQuery, workflow: Option<&str>, status: Option<&str>) -> String {
    let (value, color) = match status {
        Some("success") => ("passed", "#4c1"),
        Some("failed") => ("failed", "#e05d44"),
        Some("running") => ("running", "#007ec6"),
        Some("pending" | "waiting_for_resource") => ("pending", "#dfb317"),
        Some(s @ ("canceled" | "skipped" | "manual" | "scheduled")) => (s, "#9f9f9f"),
        _ => ("unknown", "#9f9f9f"),
    };
    badge_svg(q, (workflow.unwrap_or("pipeline"), None), (value, 58), color)
}

/// A flat badge, as GitLab draws it: the key on grey, the value on a color;
/// each with its width, the key's own text and width when `q` has them.
fn badge_svg(q: &BadgeQuery, key: (&str, Option<u32>), (value, value_width): (&str, u32), color: &str) -> String {
    let (key, default_width) = key;
    let key: String = q.key_text.as_deref().filter(|k| !k.is_empty()).unwrap_or(key).chars().take(64).collect();
    // else wide enough for its letters, in this font
    let default_width = default_width.unwrap_or(key.chars().count() as u32 * 7 + 12);
    let key_width = q.key_width.as_deref().and_then(|w| w.parse::<u32>().ok()).filter(|w| (1..=512).contains(w)).unwrap_or(default_width);
    let width = key_width + value_width;
    let key = crate::render::escape_html(&key);
    let (kx, vx) = (key_width as f64 / 2.0, key_width as f64 + value_width as f64 / 2.0);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="20" role="img" aria-label="{key}: {value}"><title>{key}: {value}</title><linearGradient id="s" x2="0" y2="100%"><stop offset="0" stop-color="#bbb" stop-opacity=".1"/><stop offset="1" stop-opacity=".1"/></linearGradient><clipPath id="r"><rect width="{width}" height="20" rx="3" fill="#fff"/></clipPath><g clip-path="url(#r)"><rect width="{key_width}" height="20" fill="#555"/><rect x="{key_width}" width="{value_width}" height="20" fill="{color}"/><rect width="{width}" height="20" fill="url(#s)"/></g><g fill="#fff" text-anchor="middle" font-family="Verdana,Geneva,DejaVu Sans,sans-serif" font-size="11"><text x="{kx}" y="15" fill="#010101" fill-opacity=".3">{key}</text><text x="{kx}" y="14">{key}</text><text x="{vx}" y="15" fill="#010101" fill-opacity=".3">{value}</text><text x="{vx}" y="14">{value}</text></g></svg>"##
    )
}

async fn upload(state: &AppState, req: Request, id: &str, secret: &str, name: &str) -> Result<Response, ApiError> {
    let (mut parts, _) = req.into_parts();
    let Viewer(v) = Viewer::from_request_parts(&mut parts, state).await?;
    let p = project_for(state, &v, id, ProjectAction::Read).await?;
    crate::services::uploads::serve(state, &v, &p, secret, name).await
}

async fn release_asset(state: &AppState, req: Request, project_path: &str, tag: &str, asset: &str) -> Result<Response, ApiError> {
    let (mut parts, _) = req.into_parts();
    let Viewer(v) = Viewer::from_request_parts(&mut parts, state).await?;
    let p = project_for(state, &v, project_path, ProjectAction::Read).await?;
    let wants_page = parts.headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("text/html"));
    let url = crate::services::releases::download_url(state, &v, &p, tag, asset).await?;
    let ours = url.starts_with('/') && !url.starts_with("//") || url.starts_with(&format!("{}/", state.cfg.server.external_url));
    // a link to another site: tools are sent on (as GitLab), a browser is told
    // where first (this host's address must not lend its name to any page)
    // links are http(s) or ftp when made; checked again where one is followed
    if !ours && !url::Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "ftp")) {
        return Err(ApiError::NotFound);
    }
    if !ours && wants_page {
        let esc = crate::render::escape_html(&url);
        let host = url::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        let body = format!(
            "<!doctype html><meta charset=utf-8><title>Download</title><p>This file of {} is hosted on <strong>{}</strong>:</p><p><a href=\"{esc}\" rel=\"noreferrer\">{esc}</a></p>",
            crate::render::escape_html(&p.full_path),
            crate::render::escape_html(&host),
        );
        return Ok(([(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"))], body).into_response());
    }
    let location = HeaderValue::from_str(&url).map_err(|e| ApiError::Internal(e.into()))?;
    Ok((StatusCode::FOUND, [(header::LOCATION, location)]).into_response())
}

/// Largest image the proxy passes on.
const MAX_PROXIED_IMAGE: usize = 10 << 20;

async fn proxied_image(state: &AppState, sig: &str, encoded: &str) -> Response {
    let Some(url) = state.images.as_ref().and_then(|px| px.verify(sig, encoded)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match crate::services::webhooks::fetch_image(state, &url, MAX_PROXIED_IMAGE).await {
        Ok((ctype, body)) => {
            let mut r = Response::new(Body::from(body));
            let h = r.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&ctype).unwrap_or(HeaderValue::from_static("application/octet-stream")));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=86400"));
            // an SVG opened on its own runs no script and loads nothing
            h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"));
            r
        }
        Err(e) => {
            tracing::debug!(%url, error = %e, "image proxy");
            (StatusCode::BAD_GATEWAY, [(header::CACHE_CONTROL, "public, max-age=300")]).into_response()
        }
    }
}

/// The web app's CSP: its own scripts (and the inline ones `index.html` carries,
/// by hash), its own API (and the `data:` and `blob:` bytes it holds), images from here (other sites' come through the image
/// proxy, unless it is off), and no framing.
fn app_csp(html: &str, proxied_images: bool) -> String {
    use base64::Engine;
    use sha2::Digest;
    static INLINE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = INLINE.get_or_init(|| regex::Regex::new(r"(?s)<script([^>]*)>(.*?)</script>").unwrap());
    let mut scripts = String::from("'self'");
    for c in re.captures_iter(html) {
        if c[1].contains("src=") {
            continue;
        }
        let digest = sha2::Sha256::digest(c[2].as_bytes());
        scripts.push_str(&format!(" 'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(digest)));
    }
    let images = if proxied_images { "'self' data: blob:" } else { "'self' data: blob: https: http:" };
    // `data:` and `blob:` to fetch too: bytes the page holds or made itself, never the network.
    // The 3D viewer's loaders read a glTF's embedded buffers and pictures so (web ModelView.tsx)
    format!(
        "default-src 'self'; script-src {scripts}; style-src 'self' 'unsafe-inline'; img-src {images}; font-src 'self' data:; \
         connect-src 'self' data: blob:; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'"
    )
}

/// Serve built assets; any other path gets `index.html` (client-side routing).
async fn spa(state: AppState, req: Request) -> Response {
    let dir = &state.cfg.server.static_dir;
    let index = dir.join("index.html");
    if req.uri().path().starts_with("/assets/") {
        // compressed at build, beside each file (web/scripts/compress.mjs): sent so to who reads it
        let mut resp = match ServeDir::new(dir).precompressed_br().precompressed_gzip().oneshot(req).await {
            Ok(r) => r.into_response(),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        };
        if resp.status().is_success() {
            resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
        }
        return resp;
    }
    match tokio::fs::read(&index).await {
        Ok(html) => {
            let csp = app_csp(&String::from_utf8_lossy(&html), state.images.is_some());
            let mut r = Response::new(Body::from(html));
            if let Ok(v) = HeaderValue::from_str(&csp) {
                r.headers_mut().insert(header::CONTENT_SECURITY_POLICY, v);
            }
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            r
        }
        Err(_) => (StatusCode::NOT_FOUND, "Forgust web UI is not built (server.static_dir). The API is at /api/v1.\n").into_response(),
    }
}

#[cfg(test)]
mod badge_tests {
    use super::*;

    #[test]
    fn coverage_badge_colors_and_text() {
        let q = BadgeQuery::default();
        let good = coverage_svg(&q, Some(96.0));
        assert!(good.contains("96.00%") && good.contains("#4c1") && good.contains(">coverage<"), "{good}");
        assert!(coverage_svg(&q, Some(91.0)).contains("#a3c51c"));
        assert!(coverage_svg(&q, Some(80.0)).contains("#dfb317"));
        assert!(coverage_svg(&q, Some(12.5)).contains("#e05d44"));
        assert!(coverage_svg(&q, None).contains("unknown"));
        let custom = BadgeQuery {
            key_text: Some("<unit \"x\">".into()),
            key_width: Some("80".into()),
            min_medium: Some("10".into()),
            ..BadgeQuery::default()
        };
        let svg = coverage_svg(&custom, Some(12.5));
        assert!(svg.contains("&lt;unit &quot;x&quot;&gt;") && !svg.contains("<unit"), "{svg}");
        assert!(svg.contains(r#"width="134""#) && svg.contains("#dfb317"));
        // an option that does not parse is left out, alone
        let bad = BadgeQuery { key_width: Some("abc".into()), min_medium: Some("NaN".into()), ..BadgeQuery::default() };
        let svg = coverage_svg(&bad, Some(80.0));
        assert!(svg.contains(r#"width="116""#) && svg.contains("#dfb317"), "{svg}");
    }

    #[test]
    fn badge_paths() {
        assert_eq!(badge_candidates("acme/api/badges/main"), vec![("acme/api", "main")]);
        assert_eq!(badge_candidates("acme/api/-/badges/feat/x"), vec![("acme/api", "feat/x")]);
        // a group named badges: both readings, the shorter project first
        assert_eq!(badge_candidates("acme/badges/api/badges/main"), vec![("acme", "api/badges/main"), ("acme/badges/api", "main")]);
        // a file named coverage.svg in a folder named badges is a page of the project
        assert_eq!(badge_candidates("acme/api/-/blob/main/docs/badges/main"), vec![]);
        assert_eq!(badge_candidates("acme/api/-/raw/main/badges/x"), vec![]);
        assert_eq!(badge_candidates("badges/main"), vec![]);
        // a project named badges
        assert_eq!(badge_candidates("acme/badges/badges/main"), vec![("acme", "badges/main"), ("acme/badges", "main")]);
    }
}
