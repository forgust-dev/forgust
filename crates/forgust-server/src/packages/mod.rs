//! A project's packages (ADR-0034): Python's, for pip, uv and twine, at GitLab's addresses under
//! `/api/v4/projects/{id}/packages/pypi`. What a file says of itself is read from the file, never
//! believed of whoever sends it; a file name is used once, so what was installed is never replaced.

pub mod pypi;
pub mod python;

use axum::body::Body;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use forgust_db::packages::Stored;

use crate::state::AppState;

/// Where the project's Python packages are published; its index is at `simple/` below.
pub fn python_address(state: &AppState, project_id: i64) -> Option<String> {
    state.cfg.packages.enabled.then(|| state.cfg.web_url(&format!("api/v4/projects/{project_id}/packages/pypi")))
}

/// The project's packages changed: its open pages read them again, its Install card too.
pub fn changed(state: &AppState, project_id: i64) {
    crate::registry::changed(state, project_id);
    state.events.publish(crate::events::Event::Install { project_id });
}

/// A package's file, once access was checked: from S3 by a link that lasts minutes, else streamed.
pub async fn download(state: &AppState, f: &Stored, method: &Method) -> anyhow::Result<Option<Response>> {
    let size = Some(f.size as u64);
    if method == Method::HEAD {
        return Ok(Some(crate::services::uploads::safe_file(Body::empty(), &f.name, size, false)));
    }
    let disposition = crate::blob::disposition(&f.name, false);
    let ttl = std::time::Duration::from_secs(300);
    if let Some(url) = state.blobs.presigned_download(&f.blob_key, ttl, "application/octet-stream", &disposition).await? {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::FOUND;
        r.headers_mut().insert(header::LOCATION, HeaderValue::from_str(url.as_str())?);
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return Ok(Some(r));
    }
    let Some((_, stream)) = state.blobs.get(&f.blob_key).await? else { return Ok(None) };
    Ok(Some(crate::services::uploads::safe_file(Body::from_stream(stream), &f.name, size, false)))
}
