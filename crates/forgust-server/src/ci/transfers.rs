//! Artifacts and caches of Forgust runners' jobs, over HTTP beside the
//! WebSocket (`forgust_runner_protocol::transfer` has the protocol). Bytes go
//! straight to the blob store when it presigns (S3); through the server
//! otherwise.
// helpers return the ready HTTP response to send when a request is refused
#![allow(clippy::result_large_err)]

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use forgust_db::ci::Build;
use forgust_runner_protocol::transfer::{JOB_TOKEN_HEADER, UploadRequest, UploadTicket, scoped_cache_key};
use futures::StreamExt;

use crate::ci::runner_api::{self, NewUpload, RecordError};
use crate::crypto;
use crate::state::AppState;

/// How long a presigned URL lasts: enough for a large upload on a slow link.
const PRESIGN_TTL: Duration = Duration::from_secs(3600);
/// Uploads never finished after this are swept, blob included.
pub const STALE_UPLOAD_SECS: i64 = 24 * 3600;
/// The report types a workflow job may upload (`artifacts.reports`).
const REPORT_TYPES: &[&str] = &["junit", "coverage_report", "dotenv"];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/jobs/{id}/uploads", post(start_upload))
        .route("/jobs/{id}/uploads/{upload}", put(put_upload).layer(DefaultBodyLimit::disable()))
        .route("/jobs/{id}/uploads/{upload}/done", post(finish_upload))
        .route("/jobs/{id}/artifacts/{dep}", get(download_artifacts))
        .route("/jobs/{id}/caches/{key}", get(download_cache))
}

fn plain(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, msg.into()).into_response()
}

fn internal(e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "runner transfer");
    plain(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
}

/// The running job `id` the request's token belongs to.
async fn job(state: &AppState, id: i64, headers: &HeaderMap) -> Result<Box<Build>, Response> {
    let token = headers.get(JOB_TOKEN_HEADER).and_then(|v| v.to_str().ok());
    runner_api::running_job(state, id, token).await
}

/// The cache key suffix the job's pipeline may use.
async fn protected(state: &AppState, b: &Build) -> Result<bool, Response> {
    match forgust_db::ci::pipeline(&state.db, b.pipeline_id).await {
        Ok(Some(p)) => Ok(p.protected),
        Ok(None) => Err(plain(StatusCode::NOT_FOUND, "no pipeline")),
        Err(e) => Err(internal(e)),
    }
}

/// A cache key the job may read or write: of its pipeline's protection.
async fn check_cache_key(state: &AppState, b: &Build, key: &str) -> Result<(), Response> {
    let p = protected(state, b).await?;
    let base = key.strip_suffix(if p { "-protected" } else { "-non_protected" });
    match base {
        Some(k) if scoped_cache_key(k, p) == key && !key.contains('/') => Ok(()),
        _ => Err(plain(StatusCode::FORBIDDEN, "this job's pipeline can't use that cache")),
    }
}

async fn start_upload(State(state): State<AppState>, Path(id): Path<i64>, headers: HeaderMap, Json(req): Json<UploadRequest>) -> Response {
    let b = match job(&state, id, &headers).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let (kind, size, blob_key) = match &req {
        UploadRequest::Artifact { file_type, file_format, size, .. } => {
            let ok =
                (file_type == "archive" && file_format == "zip") || (REPORT_TYPES.contains(&file_type.as_str()) && file_format == "gzip");
            if !ok {
                return plain(StatusCode::BAD_REQUEST, format!("can't keep a {file_format} artifact of type {file_type}"));
            }
            let limit = match runner_api::artifact_limit(&state, b.project_id).await {
                Ok(Ok(n)) => n,
                Ok(Err(msg)) => return plain(StatusCode::PAYLOAD_TOO_LARGE, msg),
                Err(e) => return internal(e),
            };
            if *size > limit {
                return plain(StatusCode::PAYLOAD_TOO_LARGE, format!("the artifacts weigh {size} bytes, more than the {limit} allowed"));
            }
            let key = format!("ci/artifacts/{}/{}/{}-{}", b.project_id, b.id, file_type, crypto::random_urlsafe(6));
            ("artifact", *size, key)
        }
        UploadRequest::Cache { key, size, sha256 } => {
            if let Err(r) = check_cache_key(&state, &b, key).await {
                return r;
            }
            match forgust_db::ci_caches::cache_sha256(&state.db, b.project_id, key).await {
                Ok(Some(have)) if have.eq_ignore_ascii_case(sha256) => return StatusCode::NO_CONTENT.into_response(),
                Ok(_) => {}
                Err(e) => return internal(e),
            }
            // a cache larger than the project keeps would evict itself (0: no limit)
            let per_project = state.cfg.ci.max_cache_bytes_per_project;
            let limit = if per_project > 0 { state.cfg.ci.max_cache_bytes.min(per_project) } else { state.cfg.ci.max_cache_bytes };
            let limit = match crate::services::quotas::cap(&state, b.project_id, limit).await {
                Ok(Ok(n)) => n,
                Ok(Err(msg)) => return plain(StatusCode::PAYLOAD_TOO_LARGE, msg),
                Err(e) => return internal(e),
            };
            if *size > limit {
                return plain(StatusCode::PAYLOAD_TOO_LARGE, format!("the cache weighs {size} bytes, more than the {limit} allowed"));
            }
            ("cache", *size, format!("ci/caches/{}/{}", b.project_id, crypto::random_urlsafe(12)))
        }
    };
    let meta = serde_json::to_value(&req).unwrap_or_default();
    let upload = match forgust_db::ci_caches::create_upload(&state.db, b.id, kind, &meta, &blob_key, size as i64).await {
        Ok(u) => u,
        Err(e) => return internal(e),
    };
    let ticket = match state.blobs.presigned_put(&blob_key, PRESIGN_TTL).await {
        Ok(Some(url)) => UploadTicket { id: upload, url: url.to_string(), presigned: true },
        Ok(None) => UploadTicket { id: upload, url: format!("/api/runner/v1/jobs/{id}/uploads/{upload}"), presigned: false },
        Err(e) => return internal(e),
    };
    (StatusCode::CREATED, Json(ticket)).into_response()
}

/// The bytes of an upload, when the blob store doesn't presign.
async fn put_upload(State(state): State<AppState>, Path((id, upload)): Path<(i64, i64)>, headers: HeaderMap, body: Body) -> Response {
    let b = match job(&state, id, &headers).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let u = match forgust_db::ci_caches::upload(&state.db, upload, b.id).await {
        Ok(Some(u)) => u,
        Ok(None) => return plain(StatusCode::NOT_FOUND, "no such upload"),
        Err(e) => return internal(e),
    };
    let stream = body.into_data_stream().map(|r| r.map_err(std::io::Error::other)).boxed();
    let (stream, _) = crate::blob::hashing(stream, Some(u.size as u64), "more bytes than announced");
    match state.blobs.put_stream(&u.blob_key, stream).await {
        Ok(n) if n == u.size as u64 => StatusCode::NO_CONTENT.into_response(),
        Ok(n) => {
            let _ = state.blobs.delete(&u.blob_key).await;
            plain(StatusCode::BAD_REQUEST, format!("{n} bytes came, {} were announced", u.size))
        }
        Err(e) => {
            let _ = state.blobs.delete(&u.blob_key).await;
            plain(StatusCode::BAD_REQUEST, format!("the upload broke off: {e}"))
        }
    }
}

async fn finish_upload(State(state): State<AppState>, Path((id, upload)): Path<(i64, i64)>, headers: HeaderMap) -> Response {
    let b = match job(&state, id, &headers).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let u = match forgust_db::ci_caches::upload(&state.db, upload, b.id).await {
        Ok(Some(u)) => u,
        Ok(None) => return plain(StatusCode::NOT_FOUND, "no such upload"),
        Err(e) => return internal(e),
    };
    // The upload row goes once its blob is kept, or deleted here: a sweep of
    // the row keeps a blob an artifact or a cache holds.
    let forget = || async {
        let mut c = state.db.acquire().await?;
        forgust_db::ci_caches::finish_upload(&mut c, u.id).await
    };
    let stored = match state.blobs.size(&u.blob_key).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    if stored != Some(u.size as u64) {
        let _ = state.blobs.delete(&u.blob_key).await;
        let _ = forget().await;
        return plain(StatusCode::BAD_REQUEST, format!("the store holds {stored:?} bytes, {} were announced", u.size));
    }
    let Ok(req) = serde_json::from_value::<UploadRequest>(u.meta) else { return internal("an upload with unreadable details") };
    match req {
        UploadRequest::Artifact { file_type, file_format, filename, expire_in, .. } => {
            let kept =
                NewUpload { file_type: &file_type, file_format: &file_format, filename: &filename, size: u.size, blob_key: &u.blob_key };
            // on failure its blob is deleted already
            let recorded = runner_api::record_artifact(&state, &b, kept, expire_in.as_deref()).await;
            if let Err(e) = forget().await {
                tracing::warn!(error = %e, upload = u.id, "a kept upload not forgotten: the sweep will");
            }
            match recorded {
                Ok(()) => StatusCode::CREATED.into_response(),
                Err(RecordError::Refused(msg)) => plain(StatusCode::BAD_REQUEST, msg),
                Err(RecordError::Internal(e)) => internal(e),
            }
        }
        UploadRequest::Cache { key, sha256, .. } => {
            let kept = async {
                let mut tx = state.db.begin().await?;
                forgust_db::ci_caches::put_cache(&mut tx, b.project_id, &key, &u.blob_key, u.size, &sha256).await?;
                forgust_db::ci_caches::finish_upload(&mut tx, u.id).await?;
                let per_project = state.cfg.ci.max_cache_bytes_per_project;
                if per_project > 0 {
                    forgust_db::ci_caches::evict(&mut *tx, b.project_id, per_project.min(i64::MAX as u64) as i64).await?;
                }
                tx.commit().await?;
                Ok::<_, anyhow::Error>(())
            };
            match kept.await {
                Ok(()) => {
                    metrics::counter!("forgust_ci_cache_bytes_total").increment(u.size as u64);
                    StatusCode::CREATED.into_response()
                }
                Err(e) => {
                    let _ = state.blobs.delete(&u.blob_key).await;
                    internal(e)
                }
            }
        }
    }
}

/// The blob as the answer: a redirect to a presigned URL, or its bytes.
async fn blob(state: &AppState, key: &str, content_type: &'static str) -> Response {
    match state.blobs.presigned_get(key, PRESIGN_TTL).await {
        Ok(Some(url)) => match HeaderValue::from_str(url.as_str()) {
            Ok(v) => (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, v)]).into_response(),
            Err(e) => internal(e),
        },
        Ok(None) => match crate::ci::trace::blob_download(state, key, content_type, None).await {
            Ok(Some(r)) => r,
            Ok(None) => plain(StatusCode::NOT_FOUND, "gone"),
            Err(e) => internal(e),
        },
        Err(e) => internal(e),
    }
}

/// The archive of `dep`, for a job of the same pipeline that needs it.
async fn download_artifacts(State(state): State<AppState>, Path((id, dep)): Path<(i64, i64)>, headers: HeaderMap) -> Response {
    let b = match job(&state, id, &headers).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Some(planned) = crate::ci::workflows::planned_job(&b) else { return plain(StatusCode::FORBIDDEN, "not a workflow job") };
    let d = match forgust_db::ci::build(&state.db, dep).await {
        Ok(Some(d)) => d,
        Ok(None) => return plain(StatusCode::NOT_FOUND, "no such job"),
        Err(e) => return internal(e),
    };
    if d.pipeline_id != b.pipeline_id || !planned.needs.contains(&d.name) {
        return plain(StatusCode::FORBIDDEN, "this job doesn't need that one");
    }
    match forgust_db::ci::artifact(&state.db, d.id, "archive").await {
        Ok(Some(a)) => blob(&state, &a.blob_key, "application/zip").await,
        // nothing to download, unlike a 404 (no such job, a lost blob)
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

async fn download_cache(State(state): State<AppState>, Path((id, key)): Path<(i64, String)>, headers: HeaderMap) -> Response {
    let b = match job(&state, id, &headers).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if let Err(r) = check_cache_key(&state, &b, &key).await {
        return r;
    }
    match forgust_db::ci_caches::use_cache(&state.db, b.project_id, &key).await {
        Ok(Some(c)) => {
            let mut r = blob(&state, &c.blob_key, "application/zstd").await;
            if let Ok(v) = HeaderValue::from_str(&c.sha256) {
                r.headers_mut().insert("X-Cache-Sha256", v);
            }
            r
        }
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}
