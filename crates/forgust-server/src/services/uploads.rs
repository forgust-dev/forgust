//! Files attached to a project (M7): images and files in comments and
//! descriptions, release files. GitLab's markdown uploads: `POST
//! /projects/:id/uploads`, served at `/-/project/<id>/uploads/<secret>/<name>`
//! to whoever can see the project.
//!
//! These are files anyone signed in who can see the project may add, served from
//! this origin: only a few image and video types are shown inline, everything else
//! downloads as `application/octet-stream`, always with `nosniff` and a sandboxing
//! CSP. They are streamed, never presigned (an S3 URL would lose the name and the
//! headers). Deleting the row queues the blob for deletion (`blob_deletions`).

use axum::extract::Multipart;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use serde::Serialize;
use utoipa::ToSchema;

use crate::auth::Principal;
use crate::auth::authz::{ProjectAction, require_project};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use forgust_db::projects::Project;
use forgust_db::releases::{NewUpload, Upload};

/// Shown inline; anything else downloads.
const INLINE: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp", "image/avif", "video/mp4", "video/webm"];

#[derive(Debug, Serialize, ToSchema)]
pub struct Uploaded {
    pub id: i64,
    /// The file name, as alt text.
    pub alt: String,
    /// `/uploads/<secret>/<name>` (GitLab's project-relative form).
    pub url: String,
    /// `/-/project/<id>/uploads/<secret>/<name>`: where it is served.
    pub full_path: String,
    /// Markdown that shows (images, videos) or links to it.
    pub markdown: String,
    pub size: i64,
}

pub fn full_path(u: &Upload) -> String {
    path_of(u.project_id, &u.secret, &u.filename)
}

/// Where an upload is served: `/-/project/<id>/uploads/<secret>/<name>`.
pub fn path_of(project_id: i64, secret: &str, filename: &str) -> String {
    format!("/-/project/{project_id}/uploads/{secret}/{}", encode(filename))
}

use crate::blob::encode_segment as encode;

pub fn describe(u: &Upload) -> Uploaded {
    let full = full_path(u);
    let alt: String = u.filename.chars().filter(|c| !"[]()".contains(*c)).collect();
    let bang = if INLINE.contains(&u.content_type.as_str()) { "!" } else { "" };
    Uploaded {
        id: u.id,
        markdown: format!("{bang}[{alt}]({full})"),
        alt,
        url: format!("/uploads/{}/{}", u.secret, encode(&u.filename)),
        full_path: full,
        size: u.size,
    }
}

/// A new upload's secret and blob key.
pub fn new_key(project_id: i64) -> (String, String) {
    let secret = hex::encode(rand::random::<[u8; 16]>());
    let key = format!("uploads/{project_id}/{secret}");
    (secret, key)
}

/// A name safe to store and show: no directories, no control characters.
fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let n: String = base.chars().filter(|c| !c.is_control()).collect::<String>().trim().trim_start_matches('.').to_string();
    let n = if n.is_empty() { "file".to_string() } else { n };
    n.chars().take(200).collect()
}

/// Store the multipart field `file`. Signed-in people who can see the project
/// (they can comment there).
pub async fn store(state: &AppState, principal: &Principal, p: &Project, mut multipart: Multipart) -> ApiResult<Upload> {
    require_project(state, principal, ProjectAction::Read, p).await?;
    crate::auth::authz::writable(p)?;
    // a person, or a CI job acting for one
    let who = principal.user().ok_or(ApiError::Unauthorized)?;
    let user = Some(who.id);
    // members get the full size; visitors of a public project a smaller one
    let member = who.is_admin || forgust_db::authz::project_level(&state.db, who.id, p.id).await?.unwrap_or(0) > 0;
    let file_limit = if member { state.cfg.limits.max_upload_bytes } else { state.cfg.limits.max_upload_bytes_non_member };
    // no more than the storage quota leaves
    let room = crate::services::quotas::room(state, p.id).await?;
    if let Some(r) = room.as_ref().filter(|r| r.full()) {
        return Err(ApiError::TooLarge(r.message()));
    }
    let limit = room.as_ref().map_or(file_limit, |r| file_limit.min(r.left));
    let per_hour = state.cfg.limits.uploads_per_hour;
    if per_hour > 0 && !who.is_admin && forgust_db::releases::recent_uploads_by(&state.db, who.id).await? >= per_hour as i64 {
        return Err(ApiError::TooMany(format!("at most {per_hour} files an hour: try again later")));
    }
    while let Some(field) = multipart.next_field().await.map_err(|e| ApiError::bad(format!("bad multipart body: {e}")))? {
        if field.name() != Some("file") {
            continue;
        }
        let filename = clean_name(field.file_name().unwrap_or("file"));
        let content_type = mime_guess::from_path(&filename).first_or_octet_stream().essence_str().to_string();
        let (secret, key) = new_key(p.id);
        let size = match crate::blob::stream_field(&state.blobs, field, &key, limit).await {
            Ok(n) => n,
            Err(crate::blob::StreamError::TooLarge) => {
                return Err(ApiError::TooLarge(match room.as_ref().filter(|r| r.left < file_limit) {
                    Some(r) => r.message(),
                    None => format!("files are limited to {} MB", file_limit >> 20),
                }));
            }
            Err(crate::blob::StreamError::Interrupted(e)) => return Err(ApiError::bad(format!("upload interrupted: {e}"))),
            Err(crate::blob::StreamError::Store(e)) => return Err(ApiError::Internal(e)),
        };
        let u = forgust_db::releases::add_upload(
            &state.db,
            NewUpload {
                project_id: p.id,
                secret: &secret,
                filename: &filename,
                size: size as i64,
                content_type: &content_type,
                blob_key: &key,
                uploaded_by: user,
                requires_code: false,
            },
        )
        .await?;
        metrics::counter!("forgust_uploaded_bytes_total").increment(size);
        return Ok(u);
    }
    Err(ApiError::bad("the `file` part is missing"))
}

/// The file at `/-/project/<id>/uploads/<secret>/<name>`; the name must match.
pub async fn serve(state: &AppState, principal: &Principal, p: &Project, secret: &str, name: &str) -> ApiResult<Response> {
    require_project(state, principal, ProjectAction::Read, p).await?;
    let u = forgust_db::releases::upload(&state.db, p.id, secret).await?.filter(|u| u.filename == name).ok_or(ApiError::NotFound)?;
    // made from the code (a tag's SBOM): for those who read it
    if u.requires_code && !crate::auth::authz::can_project(state, principal, ProjectAction::ReadCode, p).await? {
        return Err(ApiError::NotFound);
    }
    if let Some(r) = presigned(state, &u).await? {
        return Ok(r);
    }
    let Some((size, stream)) = state.blobs.get(&u.blob_key).await.map_err(ApiError::Internal)? else {
        return Err(ApiError::NotFound);
    };
    Ok(safe_file(axum::body::Body::from_stream(stream), &u.filename, Some(size), false))
}

/// Downloads (not shown inline) may come straight from S3 through a short-lived
/// presigned link that sets the name and an octet-stream type; access was
/// checked before. Inline files stay with Forgust (S3 cannot add `nosniff` or the CSP).
async fn presigned(state: &AppState, u: &Upload) -> ApiResult<Option<Response>> {
    if INLINE.contains(&u.content_type.as_str()) {
        return Ok(None);
    }
    presigned_file(state, &u.blob_key, &u.filename).await.map_err(ApiError::Internal)
}

/// The way to download a stored file from S3 itself, for minutes; none where the store has no links.
pub async fn presigned_file(state: &AppState, key: &str, name: &str) -> anyhow::Result<Option<Response>> {
    let disposition = crate::blob::disposition(name, false);
    let ttl = std::time::Duration::from_secs(300);
    let Some(url) = state.blobs.presigned_download(key, ttl, "application/octet-stream", &disposition).await? else { return Ok(None) };
    let mut r = Response::new(axum::body::Body::empty());
    *r.status_mut() = axum::http::StatusCode::FOUND;
    r.headers_mut().insert(header::LOCATION, HeaderValue::from_str(url.as_str())?);
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(Some(r))
}

/// A file people put on this origin, served so it cannot run here: a few image
/// and video types (and, with `text`, plain text) inline, anything else as an
/// `application/octet-stream` download; always `nosniff` and a sandboxing CSP.
pub fn safe_file(body: axum::body::Body, filename: &str, size: Option<u64>, text: bool) -> Response {
    let guessed = mime_guess::from_path(filename).first_or_octet_stream();
    let essence = guessed.essence_str();
    let is_text = text
        && (guessed.type_() == "text"
            || matches!(essence, "application/json" | "application/xml" | "application/x-sh" | "application/toml"));
    let ct = if INLINE.contains(&essence) {
        essence.to_string()
    } else if is_text {
        "text/plain; charset=utf-8".to_string()
    } else {
        "application/octet-stream".to_string()
    };
    let inline = INLINE.contains(&essence) || is_text;
    let mut r = Response::new(body);
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&ct) {
        h.insert(header::CONTENT_TYPE, v);
    }
    if let Some(n) = size {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(n));
    }
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    let disposition = crate::blob::disposition(filename, inline);
    if let Ok(v) = HeaderValue::from_str(&disposition) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    r
}

/// The blob store is taken as down after this many failures in a row.
const MAX_DELETION_FAILURES: u32 = 5;

/// Delete blobs whose rows are gone (run from the CI tick). A key leaves the
/// queue once its blob is gone: one that fails goes to its end, for the next
/// turn, and one the server stopped before stays where it is.
pub async fn drain_deletions(state: &AppState) -> anyhow::Result<()> {
    let Some(until) = forgust_db::releases::last_blob_deletion(&state.db).await? else { return Ok(()) };
    let mut failures = 0;
    while failures < MAX_DELETION_FAILURES {
        let queued = forgust_db::releases::blob_deletions(&state.db, until, 500).await?;
        if queued.is_empty() {
            break;
        }
        let (mut done, mut failed) = (Vec::with_capacity(queued.len()), Vec::new());
        for (id, key) in queued {
            if let Err(e) = delete_queued(state, &key).await {
                tracing::warn!(key = %key, error = %e, "blob of a deleted row not deleted: tried again later");
                failed.push(id);
                failures += 1;
                if failures >= MAX_DELETION_FAILURES {
                    break;
                }
            } else {
                failures = 0;
                done.push(id);
            }
        }
        forgust_db::releases::forget_blob_deletions(&state.db, &done).await?;
        if !failed.is_empty() {
            forgust_db::releases::requeue_blob_deletions(&state.db, &failed).await?;
        }
    }
    Ok(())
}

/// Delete a queued blob, unless something names it again.
async fn delete_queued(state: &AppState, key: &str) -> anyhow::Result<()> {
    // a registry blob pushed again since its row went: the file (named
    // by its content) is the new one's, kept
    if let Some(digest) = registry_digest(key) {
        let mut tx = state.db.begin().await?;
        forgust_db::registry::lock_blob(&mut tx, &digest).await?;
        if forgust_db::registry::blob_exists(&mut *tx, &digest).await?.is_none() {
            state.blobs.delete(key).await?;
        }
        tx.commit().await?;
        return Ok(());
    }
    // a mirrored database's blob named again by a newer copy stays
    if let Some(hex) = key.strip_prefix("mirrors/sha256/")
        && forgust_db::mirrors::names_blob(&state.db, &format!("sha256:{hex}")).await?
    {
        return Ok(());
    }
    state.blobs.delete(key).await
}

/// The digest of a registry blob's file key (`registry/blobs/sha256/<hex>`).
fn registry_digest(key: &str) -> Option<String> {
    let (algo, hex) = key.strip_prefix("registry/blobs/")?.split_once('/')?;
    (!algo.is_empty() && !hex.is_empty() && !hex.contains('/')).then(|| format!("{algo}:{hex}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_keys() {
        assert_eq!(registry_digest("registry/blobs/sha256/ab12").as_deref(), Some("sha256:ab12"));
        assert_eq!(registry_digest("registry/uploads/1/0"), None, "an upload's part");
        assert_eq!(registry_digest("lfs/ab/cd"), None);
    }

    #[test]
    fn names() {
        assert_eq!(clean_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_name("C:\\x\\shot.png"), "shot.png");
        assert_eq!(clean_name(".htaccess"), "htaccess");
        assert_eq!(clean_name("  "), "file");
        assert_eq!(encode("a b(1).tar.gz"), "a%20b%281%29.tar.gz");
    }
}
