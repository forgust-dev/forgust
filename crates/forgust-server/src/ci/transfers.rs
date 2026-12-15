//! Artifacts and caches of Forgust runners' jobs, over HTTP beside the
//! WebSocket (`forgust_runner_protocol::transfer` has the protocol). Bytes go
//! straight to the blob store when it presigns (S3); through the server
//! otherwise.
// handlers and helpers return the ready HTTP response to send when a request is refused
#![allow(clippy::result_large_err)]

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use forgust_db::ci::Build;
use forgust_runner_protocol::transfer::{
    CACHE_KEY_HEADER, CACHE_LOCAL_HEADER, JOB_TOKEN_HEADER, MAX_FALLBACK_KEY_LEN, MAX_FALLBACK_KEYS, UploadRequest, UploadTicket,
    builtin_cache_source, cache_key_protected, cache_key_scope,
};
use futures::StreamExt;

use crate::ci::runner_jobs::{self, NewUpload, RecordError, internal, plain};
use crate::crypto;
use crate::state::AppState;

/// How long a presigned URL lasts: enough for a large upload on a slow link.
const PRESIGN_TTL: Duration = Duration::from_secs(3600);
/// Uploads never finished after this are swept, blob included.
pub const STALE_UPLOAD_SECS: i64 = 24 * 3600;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/jobs/{id}/uploads", post(start_upload))
        .route("/jobs/{id}/uploads/{upload}", put(put_upload).layer(DefaultBodyLimit::disable()))
        .route("/jobs/{id}/uploads/{upload}/done", post(finish_upload))
        .route("/jobs/{id}/artifacts/{dep}", get(download_artifacts))
        .route("/jobs/{id}/caches/{key}", get(download_cache))
}

/// A refused request, or the answer.
type Answer = Result<Response, Response>;

fn bad(status: StatusCode, msg: impl AsRef<str>) -> Response {
    plain(status, msg.as_ref())
}

/// The running job `id` the request's token belongs to.
async fn job(state: &AppState, id: i64, headers: &HeaderMap) -> Result<Box<Build>, Response> {
    runner_jobs::running_job(state, id, token_of(headers)).await
}

fn token_of(headers: &HeaderMap) -> Option<&str> {
    headers.get(JOB_TOKEN_HEADER).and_then(|v| v.to_str().ok())
}

/// The job, for an upload: a cache may still come a while after the job ended
/// (`runner_jobs::cache_upload_job`), anything else only while it runs.
async fn uploading_job(state: &AppState, id: i64, headers: &HeaderMap, cache: bool) -> Result<Box<Build>, Response> {
    if !cache {
        return job(state, id, headers).await;
    }
    runner_jobs::cache_upload_job(state, id, token_of(headers)).await.map(|(b, _)| b)
}

/// The waiting upload `upload` of job `id`, and its job: an ended job's only
/// if it is a cache.
async fn upload_of(
    state: &AppState,
    id: i64,
    upload: i64,
    headers: &HeaderMap,
) -> Result<(Box<Build>, forgust_db::ci_caches::Upload), Response> {
    let (b, ended) = runner_jobs::cache_upload_job(state, id, token_of(headers)).await?;
    let u = waiting_upload(state, upload, &b).await?;
    let cache = matches!(serde_json::from_value::<UploadRequest>(u.meta.clone()), Ok(UploadRequest::Cache { .. }));
    if ended && !cache {
        return Err(bad(StatusCode::FORBIDDEN, "this job has ended: only the cache it saved may still come"));
    }
    Ok((b, u))
}

/// The job's pipeline.
async fn pipeline_of(state: &AppState, b: &Build) -> Result<forgust_db::ci::Pipeline, Response> {
    forgust_db::ci::pipeline(&state.db, b.pipeline_id).await.map_err(internal)?.ok_or_else(|| bad(StatusCode::NOT_FOUND, "no pipeline"))
}

/// A cache key the job may read or write: of its pipeline's scope only (its
/// protection, or the built-in pipeline's own).
async fn check_cache_key(state: &AppState, b: &Build, key: &str) -> Result<(), Response> {
    let p = pipeline_of(state, b).await?;
    let own = if crate::ci::pipeline::is_system(&p.source) {
        builtin_cache_source(key) == Some(p.source.as_str())
    } else {
        cache_key_protected(key) == Some(p.protected)
    };
    if own && !key.contains('/') { Ok(()) } else { Err(bad(StatusCode::FORBIDDEN, "this job's pipeline can't use that cache")) }
}

/// The shared caches one project keeps; None: no limit.
fn project_cache_cap(state: &AppState) -> Option<u64> {
    Some(state.cfg.ci.max_cache_bytes_per_project).filter(|n| *n > 0)
}

/// The upload `upload` of the job, while it waits.
async fn waiting_upload(state: &AppState, upload: i64, b: &Build) -> Result<forgust_db::ci_caches::Upload, Response> {
    forgust_db::ci_caches::upload(&state.db, upload, b.id)
        .await
        .map_err(internal)?
        .ok_or_else(|| bad(StatusCode::NOT_FOUND, "no such upload"))
}

/// A limit, or the message to refuse with (`quotas::cap`'s and `artifact_limit`'s shape).
fn limit(l: anyhow::Result<Result<u64, String>>) -> Result<u64, Response> {
    l.map_err(internal)?.map_err(|msg| bad(StatusCode::PAYLOAD_TOO_LARGE, msg))
}

async fn start_upload(State(state): State<AppState>, Path(id): Path<i64>, headers: HeaderMap, Json(req): Json<UploadRequest>) -> Answer {
    let b = uploading_job(&state, id, &headers, matches!(req, UploadRequest::Cache { .. })).await?;
    let (size, blob_key) = match &req {
        UploadRequest::Artifact { file_type, file_format, size, .. } => {
            use forgust_runner_protocol::job::{BUILTIN_REPORTS, WORKFLOW_REPORTS};
            let ok = (file_type == "archive" && file_format == "zip")
                || (file_format == "gzip"
                    && (WORKFLOW_REPORTS.iter().any(|(_, t, _)| *t == file_type)
                        // what the server trusts: from Forgust's own pipelines only
                        || (BUILTIN_REPORTS.iter().any(|(_, t, _)| *t == file_type) && crate::ci::pipeline::is_system(&pipeline_of(&state, &b).await?.source))));
            if !ok {
                return Err(bad(StatusCode::BAD_REQUEST, format!("can't keep a {file_format} artifact of type {file_type}")));
            }
            let limit = limit(runner_jobs::artifact_limit(&state, b.project_id).await)?;
            if *size > limit {
                return Err(bad(StatusCode::PAYLOAD_TOO_LARGE, format!("the artifacts weigh {size} bytes, more than the {limit} allowed")));
            }
            (*size, format!("ci/artifacts/{}/{}/{}-{}", b.project_id, b.id, file_type, crypto::random_urlsafe(6)))
        }
        UploadRequest::Cache { key, size, sha256 } => {
            check_cache_key(&state, &b, key).await?;
            // worth keeping here only if another runner could take the project's jobs
            if let Some(runner) = b.runner_id
                && !forgust_db::ci::other_runner_could_take(&state.db, b.id, runner).await.map_err(internal)?
            {
                let mut r = StatusCode::NO_CONTENT.into_response();
                r.headers_mut().insert(CACHE_LOCAL_HEADER, HeaderValue::from_static("1"));
                return Ok(r);
            }
            let have = forgust_db::ci_caches::cache_sha256(&state.db, b.project_id, key).await.map_err(internal)?;
            if have.is_some_and(|h| h.eq_ignore_ascii_case(sha256)) {
                return Ok(StatusCode::NO_CONTENT.into_response());
            }
            // a cache larger than the project keeps would evict itself
            let max = project_cache_cap(&state).map_or(state.cfg.ci.max_cache_bytes, |p| p.min(state.cfg.ci.max_cache_bytes));
            let limit = limit(crate::services::quotas::cap(&state, b.project_id, max).await)?;
            if *size > limit {
                return Err(bad(StatusCode::PAYLOAD_TOO_LARGE, format!("the cache weighs {size} bytes, more than the {limit} allowed")));
            }
            (*size, format!("ci/caches/{}/{}", b.project_id, crypto::random_urlsafe(12)))
        }
    };
    let meta = serde_json::to_value(&req).map_err(internal)?;
    let upload = forgust_db::ci_caches::create_upload(&state.db, b.id, &meta, &blob_key, size as i64).await.map_err(internal)?;
    let ticket = match state.blobs.presigned_put(&blob_key, PRESIGN_TTL).await.map_err(internal)? {
        Some(url) => UploadTicket { id: upload, url: url.to_string(), presigned: true },
        None => UploadTicket { id: upload, url: format!("/api/runner/v1/jobs/{id}/uploads/{upload}"), presigned: false },
    };
    Ok((StatusCode::CREATED, Json(ticket)).into_response())
}

/// The bytes of an upload, when the blob store doesn't presign. A cache's
/// are checked against its announced sha256.
async fn put_upload(State(state): State<AppState>, Path((id, upload)): Path<(i64, i64)>, headers: HeaderMap, body: Body) -> Answer {
    let (_, u) = upload_of(&state, id, upload, &headers).await?;
    let stream = body.into_data_stream().map(|r| r.map_err(std::io::Error::other)).boxed();
    let (stream, hashed) = crate::blob::hashing(stream, Some(u.size as u64), "more bytes than announced");
    let refused = match state.blobs.put_stream(&u.blob_key, stream).await {
        Ok(n) if n != u.size as u64 => format!("{n} bytes came, {} were announced", u.size),
        Ok(_) => match serde_json::from_value::<UploadRequest>(u.meta) {
            Ok(UploadRequest::Cache { sha256, .. }) if !hashed.finish().0.eq_ignore_ascii_case(&sha256) => {
                "the bytes don't have the announced sha256".to_string()
            }
            _ => return Ok(StatusCode::NO_CONTENT.into_response()),
        },
        Err(e) => format!("the upload broke off: {e}"),
    };
    let _ = state.blobs.delete(&u.blob_key).await;
    Err(bad(StatusCode::BAD_REQUEST, refused))
}

async fn finish_upload(State(state): State<AppState>, Path((id, upload)): Path<(i64, i64)>, headers: HeaderMap) -> Answer {
    let (b, u) = upload_of(&state, id, upload, &headers).await?;
    // The upload row goes once its blob is kept, or deleted here: a sweep of
    // the row keeps a blob an artifact or a cache holds.
    let forget = || async {
        let mut c = state.db.acquire().await?;
        forgust_db::ci_caches::finish_upload(&mut c, u.id).await
    };
    let stored = state.blobs.size(&u.blob_key).await.map_err(internal)?;
    if stored != Some(u.size as u64) {
        let _ = state.blobs.delete(&u.blob_key).await;
        let _ = forget().await;
        return Err(bad(StatusCode::BAD_REQUEST, format!("the store holds {stored:?} bytes, {} were announced", u.size)));
    }
    let req = serde_json::from_value::<UploadRequest>(u.meta).map_err(internal)?;
    match req {
        UploadRequest::Artifact { file_type, file_format, filename, expire_in, .. } => {
            let kept =
                NewUpload { file_type: &file_type, file_format: &file_format, filename: &filename, size: u.size, blob_key: &u.blob_key };
            // on failure its blob is deleted already
            let recorded = runner_jobs::record_artifact(&state, &b, kept, expire_in.as_deref()).await;
            if let Err(e) = forget().await {
                tracing::warn!(error = %e, upload = u.id, "a kept upload not forgotten: the sweep will");
            }
            match recorded {
                Ok(()) => Ok(StatusCode::CREATED.into_response()),
                Err(RecordError::Refused(msg)) => Err(bad(StatusCode::BAD_REQUEST, msg)),
                Err(RecordError::Internal(e)) => Err(internal(e)),
            }
        }
        UploadRequest::Cache { key, sha256, .. } => {
            let kept = async {
                let mut tx = state.db.begin().await?;
                forgust_db::ci_caches::put_cache(&mut tx, b.project_id, &key, &u.blob_key, u.size, &sha256).await?;
                forgust_db::ci_caches::finish_upload(&mut tx, u.id).await?;
                if let Some(cap) = project_cache_cap(&state) {
                    forgust_db::ci_caches::evict(&mut *tx, b.project_id, i64::try_from(cap).unwrap_or(i64::MAX)).await?;
                }
                tx.commit().await?;
                Ok::<_, anyhow::Error>(())
            };
            if let Err(e) = kept.await {
                let _ = state.blobs.delete(&u.blob_key).await;
                return Err(internal(e));
            }
            metrics::counter!("forgust_ci_cache_bytes_total").increment(u.size as u64);
            Ok(StatusCode::CREATED.into_response())
        }
    }
}

/// The blob as the answer: a redirect to a presigned URL, or its bytes.
pub(crate) async fn blob(state: &AppState, key: &str, content_type: &'static str) -> Answer {
    match state.blobs.presigned_get(key, PRESIGN_TTL).await.map_err(internal)? {
        Some(url) => {
            let to = HeaderValue::from_str(url.as_str()).map_err(internal)?;
            Ok((StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, to)]).into_response())
        }
        None => crate::ci::trace::blob_download(state, key, content_type, None)
            .await
            .map_err(internal)?
            .ok_or_else(|| bad(StatusCode::NOT_FOUND, "gone")),
    }
}

/// The archive of `dep`, for a job of the same pipeline that needs it; 204
/// when it kept none (a 404 is an error: no such job, a lost blob).
async fn download_artifacts(State(state): State<AppState>, Path((id, dep)): Path<(i64, i64)>, headers: HeaderMap) -> Answer {
    let b = job(&state, id, &headers).await?;
    let planned = crate::ci::workflows::planned_job(&b).ok_or_else(|| bad(StatusCode::FORBIDDEN, "not a workflow job"))?;
    let d = forgust_db::ci::build(&state.db, dep).await.map_err(internal)?.ok_or_else(|| bad(StatusCode::NOT_FOUND, "no such job"))?;
    if d.pipeline_id != b.pipeline_id || !planned.needs.contains(&d.name) {
        return Err(bad(StatusCode::FORBIDDEN, "this job doesn't need that one"));
    }
    match forgust_db::ci::artifact(&state.db, d.id, "archive").await.map_err(internal)? {
        Some(a) => blob(&state, &a.blob_key, "application/zip").await,
        None => Ok(StatusCode::NO_CONTENT.into_response()),
    }
}

/// A shared cache, with its sha256 and key; 204 when there is none yet.
/// `?fallback=<prefix>` (repeated): when `key` has none, the newest cache of
/// the same scope starting with the first prefix that has one.
async fn download_cache(
    State(state): State<AppState>,
    Path((id, key)): Path<(i64, String)>,
    Query(query): Query<Vec<(String, String)>>,
    headers: HeaderMap,
) -> Answer {
    let b = job(&state, id, &headers).await?;
    check_cache_key(&state, &b, &key).await?;
    let fallbacks: Vec<&str> = query.iter().filter(|(k, _)| k == "fallback").map(|(_, v)| v.as_str()).collect();
    if fallbacks.len() > MAX_FALLBACK_KEYS {
        return Err(bad(StatusCode::BAD_REQUEST, format!("at most {MAX_FALLBACK_KEYS} fallback keys")));
    }
    if fallbacks.iter().any(|f| f.is_empty() || f.len() > MAX_FALLBACK_KEY_LEN || f.contains('/')) {
        return Err(bad(StatusCode::BAD_REQUEST, "a fallback key is a non-empty prefix of a key, without `/`"));
    }
    let mut found = forgust_db::ci_caches::use_cache(&state.db, b.project_id, &key).await.map_err(internal)?.map(|c| (key.clone(), c));
    if found.is_none() {
        // checked above: the key is scoped, and the fallbacks keep to its scope
        let scope = cache_key_scope(&key).ok_or_else(|| bad(StatusCode::BAD_REQUEST, "an unscoped cache key"))?;
        if !fallbacks.is_empty() {
            let prefixes: Vec<String> = fallbacks.iter().map(|f| (*f).to_owned()).collect();
            found = forgust_db::ci_caches::use_cache_by_prefix(&state.db, b.project_id, &prefixes, scope).await.map_err(internal)?;
        }
    }
    let Some((matched, c)) = found else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let mut r = blob(&state, &c.blob_key, "application/zstd").await?;
    if let Ok(v) = HeaderValue::from_str(&c.sha256) {
        r.headers_mut().insert("X-Cache-Sha256", v);
    }
    if let Ok(v) = HeaderValue::from_str(&matched) {
        r.headers_mut().insert(CACHE_KEY_HEADER, v);
    }
    Ok(r)
}
