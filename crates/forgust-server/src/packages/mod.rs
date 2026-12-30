//! A project's packages (ADR-0034): Python's, for pip, uv and twine, under
//! `/api/v4/projects/{id}/packages/pypi`. What a file says of itself is read from the file, never
//! believed of whoever sends it; a file name is used once, so what was installed is never replaced.

// whoever may publish sends these (no `indexing_slicing`: it takes a JSON value's keys for an array's)
#![cfg_attr(
    not(test),
    warn(clippy::arithmetic_side_effects, clippy::expect_used, clippy::panic, clippy::string_slice, clippy::unwrap_used)
)]

pub mod pypi;
pub mod python;

use axum::body::Body;
use axum::http::Method;
use axum::response::Response;
use forgust_db::packages::Stored;

use crate::api::dto::{PackageAddresses, PythonIndex};
use crate::blob::{ascii_name, encode_segment};
use crate::services::uploads::{presigned_file, safe_file};
use crate::state::AppState;

/// Where a project's packages are published and installed, by its number or its full path; none
/// while the package registry is off.
pub fn addresses(state: &AppState, id: &str, full_path: &str) -> Option<PackageAddresses> {
    state.cfg.packages.enabled.then(|| {
        let publish = state.cfg.web_url(&format!("api/v4/projects/{}/packages/pypi", encode_segment(id)));
        PackageAddresses { python: PythonIndex { index: format!("{publish}/simple/"), publish, index_name: ascii_name(full_path) } }
    })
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
        return Ok(Some(safe_file(Body::empty(), &f.name, size, false)));
    }
    if let Some(r) = presigned_file(state, &f.blob_key, &f.name).await? {
        return Ok(Some(r));
    }
    let Some((_, stream)) = state.blobs.get(&f.blob_key).await? else { return Ok(None) };
    Ok(Some(safe_file(Body::from_stream(stream), &f.name, size, false)))
}
