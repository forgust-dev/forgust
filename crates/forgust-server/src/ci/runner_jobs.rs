//! What a Forgust runner's session (`forgust_runner`) and its transfers
//! (`transfers`) share: runner tokens, claiming a job with its job token,
//! checking a job token, and keeping an artifact.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use forgust_db::ci::{Build, Runner};
use serde_json::json;

use crate::ci::pipeline;
use crate::crypto;
use crate::state::AppState;

pub(crate) fn plain(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "message": msg }))).into_response()
}

fn forbidden() -> Response {
    plain(StatusCode::FORBIDDEN, "403 Forbidden")
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "runner API error");
    plain(StatusCode::INTERNAL_SERVER_ERROR, "500 Internal Server Error")
}

pub const RUNNER_TOKEN_PREFIX: &str = "glrt-";

/// A new `glrt-` token and its last four characters (shown to tell tokens apart).
pub fn new_runner_token() -> (String, String) {
    let token = crypto::random_token(RUNNER_TOKEN_PREFIX);
    let last4 = token[token.len() - 4..].to_string();
    (token, last4)
}

/// Replace a runner's token; returns the new one (shown once). A Forgust
/// runner is unregistered (see [`forgust_db::ci::set_runner_token`]).
pub async fn rotate_token(state: &AppState, runner_id: i64) -> anyhow::Result<String> {
    let (token, last4) = new_runner_token();
    forgust_db::ci::set_runner_token(&state.db, runner_id, &crypto::token_hash(&token), &last4).await?;
    Ok(token)
}

/// Claim a job for `runner` and give it a job token, in one short
/// transaction. A job with no user (jobs run as a person) is failed and the
/// next one looked at.
pub(crate) async fn claim_with_token(state: &AppState, runner: &Runner, manager_id: i64) -> anyhow::Result<Option<(Build, String)>> {
    let (mut tx, mut build) = loop {
        let mut tx = state.db.begin().await?;
        let Some(build) = forgust_db::ci::claim(&mut tx, runner, manager_id).await? else { return Ok(None) };
        if build.user_id.is_some() {
            break (tx, build);
        }
        // jobs run as a person (their token acts for them): none, no run
        forgust_db::ci::finish_running(&mut *tx, build.id, "failed", Some("runner_configuration_error"), None).await?;
        tx.commit().await?;
        pipeline::process(state, build.pipeline_id).await?;
    };
    if let Some(max) = runner.maximum_timeout_secs
        && build.timeout_secs > max
    {
        build.timeout_secs = max;
        forgust_db::ci::set_build_timeout(&mut *tx, build.id, max).await?;
    }
    let token = crypto::random_token(crypto::prefix::JOB);
    let expires = chrono::Utc::now() + chrono::Duration::seconds(build.timeout_secs as i64 + 3600);
    let user_id = build.user_id.expect("checked above");
    forgust_db::ci::create_build_token(&mut *tx, &crypto::token_hash(&token), build.project_id, user_id, build.id, expires).await?;
    tx.commit().await?;
    Ok(Some((build, token)))
}

/// A claimed job is on its way to a runner: tell whoever listens, and start
/// the pipeline if it is its first job.
pub(crate) async fn started(state: &AppState, build: &Build) -> anyhow::Result<()> {
    match forgust_db::ci::pipeline(&state.db, build.pipeline_id).await? {
        Some(pipeline) => started_in(state, build, &pipeline).await,
        None => Ok(()),
    }
}

async fn started_in(state: &AppState, build: &Build, pipeline: &forgust_db::ci::Pipeline) -> anyhow::Result<()> {
    crate::ci::hooks::announce(state, build, "running").await;
    if pipeline.status != "running" {
        pipeline::process(state, pipeline.id).await?;
    }
    Ok(())
}

/// The job a token belongs to, which must be `id` and still running (or the
/// response to send instead).
pub(crate) async fn running_job(state: &AppState, id: i64, token: Option<&str>) -> Result<Box<Build>, Response> {
    let Some(token) = token else { return Err(forbidden()) };
    match forgust_db::ci::build_by_token(&state.db, &crypto::token_hash(token)).await {
        Ok(Some(b)) if b.id != id => Err(forbidden()),
        Ok(Some(b)) if pipeline::holds_runner(&b.status) => Ok(Box::new(b)),
        // finished or canceled
        Ok(Some(_)) | Ok(None) => Err(forbidden()),
        Err(e) => Err(internal(e)),
    }
}

/// How long after its end a job may still send the cache it saved: its
/// runner uploads a shared cache after reporting the result.
pub(crate) const CACHE_UPLOAD_GRACE_SECS: i64 = 600;

/// The job `id` for a cache upload: running, or ended within
/// [`CACHE_UPLOAD_GRACE_SECS`] with the token it had then. The flag says
/// it has ended: the caller then takes nothing but a cache.
pub(crate) async fn cache_upload_job(state: &AppState, id: i64, token: Option<&str>) -> Result<(Box<Build>, bool), Response> {
    let refused = match running_job(state, id, token).await {
        Ok(b) => return Ok((b, false)),
        Err(r) => r,
    };
    let Some(token) = token else { return Err(refused) };
    match forgust_db::ci::build_by_ended_token(&state.db, &crypto::token_hash(token), CACHE_UPLOAD_GRACE_SECS).await {
        Ok(Some(b)) if b.id == id => Ok((Box::new(b), true)),
        Ok(_) => Err(refused),
        Err(e) => Err(internal(e)),
    }
}

/// The most an artifact of the project may weigh now: the instance's limit,
/// less what the project's artifacts and its storage quotas leave; Err with
/// the message when nothing is left.
pub(crate) async fn artifact_limit(state: &AppState, project_id: i64) -> anyhow::Result<Result<u64, String>> {
    let mut limit = state.cfg.ci.max_artifact_bytes;
    let quota = state.cfg.ci.max_artifact_bytes_per_project;
    if quota > 0 {
        let used = forgust_db::ci::artifact_bytes(&state.db, project_id).await?.max(0) as u64;
        if used >= quota {
            return Ok(Err("the project's artifact storage is full".into()));
        }
        limit = limit.min(quota - used);
    }
    // the project's and its namespace's storage quotas
    crate::services::quotas::cap(state, project_id, limit).await
}

/// An artifact stored in the blob store, to keep.
pub(crate) struct NewUpload<'a> {
    pub file_type: &'a str,
    pub file_format: &'a str,
    pub filename: &'a str,
    pub size: i64,
    pub blob_key: &'a str,
}

pub(crate) enum RecordError {
    /// The artifact is refused (a bad dotenv report): its blob is gone.
    Refused(String),
    Internal(anyhow::Error),
}

/// Keep an artifact the runner stored: check a dotenv report, set its
/// expiry, and replace the job's artifact of that type. On failure its blob
/// is deleted.
pub(crate) async fn record_artifact(state: &AppState, b: &Build, a: NewUpload<'_>, expire_in: Option<&str>) -> Result<(), RecordError> {
    let (file_type, file_format, filename, size, key) = (a.file_type, a.file_format, a.filename, a.size, a.blob_key);
    // a dotenv report is checked now: GitLab refuses a bad one at upload
    let dotenv = if file_type == "dotenv" {
        let parsed = crate::ci::reports::read(state, key, file_format, crate::ci::reports::DOTENV_MAX_BYTES)
            .await
            .map_err(|e| format!("dotenv: {e}"))
            .and_then(|d| crate::ci::reports::parse_dotenv(&d));
        match parsed {
            Ok(v) => Some(v),
            Err(e) => {
                let _ = state.blobs.delete(key).await;
                return Err(RecordError::Refused(e));
            }
        }
    } else {
        None
    };
    let expire_in = expire_in.filter(|s| !s.is_empty()).unwrap_or(&state.cfg.ci.default_artifact_expire_in);
    // unreadable values get the default, not "forever"; huge ones are capped
    const MAX_KEEP_SECS: i64 = 100 * 365 * 86400;
    let expire_at = if expire_in.trim().eq_ignore_ascii_case("never") {
        None
    } else {
        let secs = pipeline::parse_duration(expire_in)
            .or_else(|| pipeline::parse_duration(&state.cfg.ci.default_artifact_expire_in))
            .unwrap_or(30 * 86400)
            .clamp(0, MAX_KEEP_SECS);
        Some(chrono::Utc::now() + chrono::Duration::seconds(secs))
    };
    let result = async {
        let mut tx = state.db.begin().await?;
        let old = forgust_db::ci::upsert_artifact(
            &mut tx,
            forgust_db::ci::NewArtifact {
                build_id: b.id,
                project_id: b.project_id,
                file_type,
                file_format,
                filename,
                size,
                blob_key: key,
                expire_at,
            },
        )
        .await?;
        if let Some(vars) = &dotenv {
            forgust_db::ci::set_dotenv(&mut tx, b.id, vars).await?;
        }
        tx.commit().await?;
        Ok::<_, anyhow::Error>(old)
    }
    .await;
    match result {
        Ok(old) => {
            if let Some(old) = old {
                let _ = state.blobs.delete(&old).await;
            }
            metrics::counter!("forgust_ci_artifact_bytes_total").increment(size as u64);
            Ok(())
        }
        Err(e) => {
            let _ = state.blobs.delete(key).await;
            Err(RecordError::Internal(e))
        }
    }
}
