//! AI review: the instance's endpoint (administrators), a project's switch
//! (Maintainers), and a merge request's reviews (the bot's `/review`, or the
//! API) and what the AI suggests for it (`/describe`, `/labels`: applied here).

use axum::Json;
use axum::extract::{Path, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::project_for;
use crate::auth::authz::{ProjectAction, can_project};
use crate::auth::{Admin, SignedIn, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::secret_storage::REFERENCE;
use crate::services::ai_review as svc;
use crate::services::stored_secrets::{self, Owner};
use crate::state::AppState;
use forgust_db::merge_requests::MergeRequest;
use forgust_db::projects::Project;

// ------------------------------------------------------------ project

#[derive(Serialize, ToSchema)]
pub struct AiReviewSettings {
    /// The instance has AI review on and set up.
    pub available: bool,
    pub enabled: bool,
    /// What the AI does by itself when a merge request is ready: a title and a description.
    pub auto_describe: svc::Auto,
    /// Labels.
    pub auto_labels: svc::Auto,
    /// A review.
    pub auto_review: bool,
    /// Where the code of reviewed merge requests is sent (host of the endpoint).
    pub endpoint: Option<String>,
    pub model: String,
}

/// What to change; absent: as it was.
#[derive(Deserialize, ToSchema)]
pub struct AiReviewSettingsBody {
    pub enabled: Option<bool>,
    /// By itself when a merge request is ready: a title and a description.
    pub auto_describe: Option<svc::Auto>,
    /// Labels.
    pub auto_labels: Option<svc::Auto>,
    /// A review.
    pub auto_review: Option<bool>,
}

async fn settings_of(state: &AppState, project_id: i64) -> ApiResult<AiReviewSettings> {
    let c = svc::config(state).await.map_err(ApiError::Internal)?;
    let s = forgust_db::ai_review::get(&state.db, project_id).await?;
    let auto = |stored: Option<&String>| stored.map_or(svc::Auto::Off, |a| svc::Auto::stored(a));
    Ok(AiReviewSettings {
        available: svc::usable(&c),
        enabled: s.as_ref().is_some_and(|s| s.enabled),
        auto_describe: auto(s.as_ref().map(|s| &s.auto_describe)),
        auto_labels: auto(s.as_ref().map(|s| &s.auto_labels)),
        auto_review: s.as_ref().is_some_and(|s| s.auto_review),
        endpoint: svc::endpoint_host(&c),
        model: c.model,
    })
}

/// AI review of the project's merge requests (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/ai_review", responses((status = 200, body = AiReviewSettings)), tag = "ai_review")]
pub async fn get(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<AiReviewSettings>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    Ok(Json(settings_of(&state, p.id).await?))
}

/// Turn AI review on or off for the project, and choose what it does by itself.
#[utoipa::path(put, path = "/api/v1/projects/{id}/ai_review", request_body = AiReviewSettingsBody, responses((status = 200, body = AiReviewSettings)), tag = "ai_review")]
pub async fn set(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
    Json(body): Json<AiReviewSettingsBody>,
) -> ApiResult<Json<AiReviewSettings>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let change = svc::Change { enabled: body.enabled, describe: body.auto_describe, labels: body.auto_labels, review: body.auto_review };
    svc::configure(&state, &principal, &p, change).await?;
    Ok(Json(settings_of(&state, p.id).await?))
}

// ------------------------------------------------------------ merge request

#[derive(Serialize, ToSchema)]
pub struct AiReviewRun {
    pub pipeline_iid: i64,
    pub pipeline_status: String,
    /// pending, posted, outdated or failed
    pub state: String,
    pub base_sha: String,
    pub head_sha: String,
    /// Reviewed the merge request's latest version.
    pub current: bool,
    /// Reviewed only the changes since an earlier review (from its head).
    pub incremental: bool,
    /// Line comments posted: each opens a thread.
    pub comments_posted: i32,
    pub comments_dropped: i32,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// `/describe`'s latest suggestion.
#[derive(Serialize, ToSchema)]
pub struct AiDescription {
    /// pending, posted, outdated or failed
    pub state: String,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Suggested for the merge request's latest version.
    pub current: bool,
    pub applied: bool,
    /// The viewer may apply it (edits the merge request).
    pub can_apply: bool,
    /// The comment it is posted in (Apply goes under it); none when it was applied without a person.
    pub note_id: Option<i64>,
    pub error: Option<String>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// `/labels`' latest suggestion.
#[derive(Serialize, ToSchema)]
pub struct AiLabels {
    /// pending, posted, outdated or failed
    pub state: String,
    /// Those the merge request did not have.
    pub labels: Vec<String>,
    pub applied: bool,
    /// The viewer may apply them (can push).
    pub can_apply: bool,
    /// The comment they are posted in (Apply goes under it); none when none fits, or when they were put on without a person.
    pub note_id: Option<i64>,
}

#[derive(Default, Serialize, ToSchema)]
pub struct AiReviewStatus {
    /// AI review is on for the project (and the instance).
    pub available: bool,
    /// The viewer may ask for a review.
    pub can_request: bool,
    /// Where a review sends the code (for who can push).
    pub endpoint: Option<String>,
    /// The latest review.
    pub latest: Option<AiReviewRun>,
    /// The latest suggested description.
    pub describe: Option<AiDescription>,
    /// The latest suggested labels.
    pub labels: Option<AiLabels>,
    /// The command the AI is at on this merge request (review, describe,
    /// labels or ask): one at a time.
    pub working_on: Option<String>,
}

async fn status_of(state: &AppState, principal: &crate::auth::Principal, p: &Project, mr: &MergeRequest) -> ApiResult<AiReviewStatus> {
    // a project that never turned it on has no reviews: the usual answer, cheap
    let Some(settings) = forgust_db::ai_review::get(&state.db, p.id).await? else {
        return Ok(AiReviewStatus::default());
    };
    use forgust_db::ai_review as runs;
    use svc::report::Command;
    // what does not depend on the rest, at once
    let (c, pusher, head, review, describe, labels, working_on) = tokio::try_join!(
        async { svc::config(state).await.map_err(ApiError::Internal) },
        // where the code goes and why a run failed are for who can push
        crate::auth::authz::asking(can_project(state, principal, ProjectAction::Push, p)),
        async { Ok(forgust_db::merge_requests::latest_diff(&state.db, mr.id).await?.map(|d| d.head_sha)) },
        async { Ok(runs::latest(&state.db, mr.id, Command::Review.name()).await?) },
        async { Ok(runs::latest(&state.db, mr.id, Command::Describe.name()).await?) },
        async { Ok(runs::latest(&state.db, mr.id, Command::Labels.name()).await?) },
        async { Ok(runs::going(&state.db, mr.id).await?) },
    )?;
    let on = svc::usable(&c) && settings.enabled;
    let open = mr.state == "opened" && !p.archived();
    let can_request = on && open && pusher;
    let current = |r: &runs::Run| head.as_deref() == Some(r.head_sha.as_str());
    let latest = async {
        ApiResult::Ok(match review {
            Some(r) => {
                let (pl, shown) = shown_state(state, &r).await?;
                let incremental = runs::is_incremental(&state.db, mr.id, r.pipeline_id, &r.base_sha).await?;
                Some(AiReviewRun {
                    incremental,
                    pipeline_iid: pl.as_ref().map_or(0, |pl| pl.iid),
                    pipeline_status: pl.map_or_else(String::new, |pl| pl.status),
                    current: current(&r),
                    state: shown,
                    base_sha: r.base_sha,
                    head_sha: r.head_sha,
                    comments_posted: r.comments_posted,
                    comments_dropped: r.comments_dropped,
                    error: r.error.filter(|_| pusher),
                    created_at: r.created_at,
                    finished_at: r.finished_at,
                })
            }
            None => None,
        })
    };
    let describe = async {
        ApiResult::Ok(match describe {
            Some(r) => {
                let (_, shown) = shown_state(state, &r).await?;
                let applied = r.applied_at.is_some();
                let can_apply = r.state == "posted"
                    && !applied
                    && open
                    && crate::auth::authz::asking(crate::services::mr::may_edit(state, principal, p, mr)).await.is_ok();
                Some(AiDescription {
                    can_apply,
                    note_id: r.suggestion_note_id,
                    state: shown,
                    current: current(&r),
                    title: r.suggested_title,
                    description: r.suggested_description,
                    applied,
                    error: r.error.filter(|_| pusher),
                    finished_at: r.finished_at,
                })
            }
            None => None,
        })
    };
    let labels = async {
        ApiResult::Ok(match labels {
            Some(r) => {
                let (_, shown) = shown_state(state, &r).await?;
                let applied = r.applied_at.is_some();
                let labels = r.suggested_labels.unwrap_or_default();
                let can_apply = r.state == "posted" && !applied && !labels.is_empty() && open && pusher;
                Some(AiLabels { can_apply, note_id: r.suggestion_note_id, state: shown, labels, applied })
            }
            None => None,
        })
    };
    let (latest, describe, labels) = tokio::try_join!(latest, describe, labels)?;
    Ok(AiReviewStatus {
        available: on,
        can_request,
        endpoint: (on && pusher).then(|| svc::endpoint_host(&c)).flatten(),
        latest,
        describe,
        labels,
        working_on,
    })
}

/// A run's pipeline, and its state as shown: pending while its pipeline
/// goes on (a retried job goes on too).
async fn shown_state(state: &AppState, r: &forgust_db::ai_review::Run) -> ApiResult<(Option<forgust_db::ci::Pipeline>, String)> {
    let pl = forgust_db::ci::pipeline(&state.db, r.pipeline_id).await?;
    let going = pl.as_ref().is_some_and(|pl| forgust_db::ci::ACTIVE.contains(&pl.status.as_str()));
    Ok((pl, if going { "pending".into() } else { r.state.clone() }))
}

/// The merge request's latest AI review.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}/ai_review", responses((status = 200, body = AiReviewStatus)), tag = "ai_review")]
pub async fn mr_status(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<AiReviewStatus>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let mr = forgust_db::merge_requests::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(status_of(&state, &v, &p, &mr).await?))
}

/// Ask for an AI review of the merge request's latest version (who can push).
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/ai_review", responses((status = 200, body = AiReviewStatus)), tag = "ai_review")]
pub async fn mr_request(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<AiReviewStatus>> {
    let p = project_for(&state, &principal, &id, ProjectAction::ReadCode).await?;
    let mr = forgust_db::merge_requests::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    svc::request(&state, &principal, &p, &mr, svc::Ask::Review, svc::From::Request).await?;
    Ok(Json(status_of(&state, &principal, &p, &mr).await?))
}

/// Apply the latest AI-suggested title and description (`/describe`) to the
/// merge request (who may edit it).
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/ai_review/description", responses((status = 200, body = AiReviewStatus)), tag = "ai_review")]
pub async fn mr_apply_description(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<AiReviewStatus>> {
    let p = project_for(&state, &principal, &id, ProjectAction::ReadCode).await?;
    let mr = forgust_db::merge_requests::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    svc::apply_description(&state, &principal, &p, &mr).await?;
    let mr = forgust_db::merge_requests::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(status_of(&state, &principal, &p, &mr).await?))
}

/// Add the latest AI-suggested labels (`/labels`) to the merge request's (who can push).
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/ai_review/labels", responses((status = 200, body = AiReviewStatus)), tag = "ai_review")]
pub async fn mr_apply_labels(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<AiReviewStatus>> {
    let p = project_for(&state, &principal, &id, ProjectAction::ReadCode).await?;
    let mr = forgust_db::merge_requests::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    svc::apply_labels(&state, &principal, &p, &mr).await?;
    Ok(Json(status_of(&state, &principal, &p, &mr).await?))
}

// ------------------------------------------------------------ admin

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AdminAiReview {
    pub enabled: bool,
    /// Which API (`openai`: any OpenAI-compatible endpoint); the reviewer
    /// image says which it knows.
    pub provider: String,
    /// The API's base, reached from the runners (e.g. `http://ollama:11434/v1`).
    pub base_url: String,
    pub model: String,
    /// The reviewer image set here; "" follows the default (`default_image`).
    #[serde(default)]
    pub image: String,
    pub tags: Vec<String>,
    pub max_concurrent: u32,
    pub timeout_secs: u64,
    pub max_comments: u32,
    /// The reviewer's options (`CONTEXT_TOKENS`, `EXTRA_BODY`...), given to
    /// the job as `AI_REVIEW_<NAME>`. Not masked: no secrets.
    #[serde(default)]
    pub options: std::collections::BTreeMap<String, String>,
    /// Read: the names of the secret options set. Their values are never returned.
    #[serde(default)]
    pub secret_option_names: Vec<String>,
    /// Write: the secret options, all of them ({} removes them); absent keeps them.
    #[serde(default, skip_serializing)]
    pub secret_options: Option<std::collections::BTreeMap<String, String>>,
    /// PEM of an in-house CA the endpoint's certificate is signed by.
    pub ca_pem: Option<String>,
    /// Read: whether a key is set. Never returned.
    #[serde(default)]
    pub api_key_set: bool,
    /// Write: a new key; "" removes it; absent keeps it.
    #[serde(default, skip_serializing)]
    pub api_key: Option<String>,
}

/// The model endpoint: http(s), without credentials in it.
fn check_base_url(url: &str) -> ApiResult<()> {
    if crate::services::webhooks::validate_url(url).is_ok_and(|u| u.password().is_none()) {
        return Ok(());
    }
    Err(ApiError::bad("the endpoint is an http(s) URL like https://api.openai.com/v1, without credentials (the key has its own field)"))
}

#[derive(Serialize, ToSchema)]
pub struct AdminAiReviewStatus {
    #[serde(flatten)]
    pub settings: AdminAiReview,
    /// The image when none is set here: the config file's, by default the
    /// reviewer released with this server (it moves with each upgrade).
    pub default_image: String,
    pub enabled_projects: i64,
    pub active_runs: i64,
}

async fn admin_status(state: &AppState) -> ApiResult<AdminAiReviewStatus> {
    let i = forgust_db::ai_review::instance(&state.db).await?;
    let file = &state.cfg.ai_review;
    // whether there is a key, not the key: one that no longer decrypts (the
    // server's secret changed) can still be replaced from this page
    let key_set = i.api_key_enc.is_some() || file.api_key.as_deref().is_some_and(|k| !k.is_empty());
    let secret_option_names: Vec<String> = match &i.secret_options_enc {
        Some(sealed) => match state.secrets.decrypt_json::<std::collections::BTreeMap<String, String>>(sealed) {
            Ok(m) => m.into_keys().collect(),
            Err(e) => {
                tracing::warn!(error = %e, "the AI review secret options do not decrypt: set them again");
                Vec::new()
            }
        },
        None => file.secret_options.keys().cloned().collect(),
    };
    // the image set here, apart from the default it falls back to
    let image = i.overrides.get("image").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let c = svc::config_of(state, i.overrides);
    Ok(AdminAiReviewStatus {
        default_image: file.image.clone(),
        settings: AdminAiReview {
            enabled: c.enabled,
            provider: c.provider,
            base_url: c.base_url,
            model: c.model,
            image,
            tags: c.tags,
            max_concurrent: c.max_concurrent,
            timeout_secs: c.timeout_secs,
            max_comments: c.max_comments,
            options: c.options,
            secret_option_names,
            secret_options: None,
            ca_pem: c.ca_pem,
            api_key_set: key_set,
            api_key: None,
        },
        enabled_projects: forgust_db::ai_review::enabled_count(&state.db).await?,
        active_runs: forgust_db::ai_review::active(&state.db).await?,
    })
}

/// AI review on this instance: the settings in effect (the config file, then changes made here).
#[utoipa::path(get, path = "/api/v1/admin/ai_review", responses((status = 200, body = AdminAiReviewStatus)), tag = "ai_review")]
pub async fn admin_get(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<AdminAiReviewStatus>> {
    Ok(Json(admin_status(&state).await?))
}

/// Change AI review on this instance: provider, endpoint, model, key, image, limits, options (administrators only).
#[utoipa::path(put, path = "/api/v1/admin/ai_review", request_body = AdminAiReview, responses((status = 200, body = AdminAiReviewStatus)), tag = "ai_review")]
pub async fn admin_set(
    State(state): State<AppState>,
    Admin(_, principal): Admin,
    Json(s): Json<AdminAiReview>,
) -> ApiResult<Json<AdminAiReviewStatus>> {
    let base_url = s.base_url.trim();
    if !base_url.is_empty() {
        check_base_url(base_url)?;
    }
    if s.enabled && (base_url.is_empty() || s.model.trim().is_empty()) {
        return Err(ApiError::bad("turning AI review on needs an endpoint and a model"));
    }
    if s.model.len() > 200 || s.model.chars().any(char::is_control) {
        return Err(ApiError::bad("the model is a name like gpt-4.1 or qwen2.5-coder:32b"));
    }
    // the default is not saved: an upgrade moves it
    let image = Some(s.image.trim()).filter(|i| !i.is_empty() && *i != state.cfg.ai_review.image);
    if image.is_some_and(|i| i.chars().any(char::is_whitespace) || i.len() > 512) {
        return Err(ApiError::bad(format!("the image is a name like ghcr.io/forgust-dev/forgust-reviewer:{}", env!("CARGO_PKG_VERSION"))));
    }
    if !(1..=50).contains(&s.max_concurrent) {
        return Err(ApiError::bad("1 to 50 reviews at once"));
    }
    if !(60..=7_200).contains(&s.timeout_secs) {
        return Err(ApiError::bad("the timeout is 1 minute to 2 hours"));
    }
    if !(1..=50).contains(&s.max_comments) {
        return Err(ApiError::bad("1 to 50 comments per review"));
    }
    let provider = s.provider.trim();
    if provider.is_empty() || provider.len() > 64 || !provider.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(ApiError::bad("the provider is a name like openai"));
    }
    let names_ok = |m: &std::collections::BTreeMap<String, String>| -> ApiResult<()> {
        if m.len() > 50 {
            return Err(ApiError::bad("at most 50 options"));
        }
        if let Some(k) = m.keys().find(|k| !svc::option_name_ok(k)) {
            return Err(ApiError::bad(format!(
                "`{k}` is not an option name (A-Z, 0-9, _; not {}, which Forgust sets)",
                svc::RESERVED_OPTIONS.join(", ")
            )));
        }
        if m.values().any(|v| v.len() > 4096) {
            return Err(ApiError::bad("an option's value is at most 4096 characters"));
        }
        Ok(())
    };
    names_ok(&s.options)?;
    if let Some(m) = &s.secret_options {
        names_ok(m)?;
    }
    let ca_pem = s.ca_pem.as_deref().map(str::trim).filter(|p| !p.is_empty());
    if ca_pem.is_some_and(|p| !p.contains("-----BEGIN CERTIFICATE-----") || p.len() > 100_000) {
        return Err(ApiError::bad("the CA is PEM (-----BEGIN CERTIFICATE-----)"));
    }
    let tags: Vec<String> = s.tags.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    let overrides = svc::Overrides {
        enabled: s.enabled,
        provider: provider.to_string(),
        base_url: base_url.to_string(),
        model: s.model.trim().to_string(),
        image: image.map(str::to_string),
        tags,
        max_concurrent: s.max_concurrent,
        timeout_secs: s.timeout_secs,
        max_comments: s.max_comments,
        options: s.options,
        ca_pem: ca_pem.map(str::to_string),
    };
    let sealed = match s.api_key.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(k) if k.len() > 4096 => return Err(ApiError::bad("the key is at most 4096 characters")),
        Some(k) => Some(Some(stored_secrets::seal(&state, Owner::Instance, k).await?)),
    };
    let sealed_options = match &s.secret_options {
        None => None,
        Some(m) if m.is_empty() => Some(None),
        Some(m) => {
            // a reference is kept without the spaces around it
            let trimmed = |v: &String| if v.trim_start().starts_with(REFERENCE) { v.trim().to_string() } else { v.clone() };
            let m: std::collections::BTreeMap<_, _> = m.iter().map(|(k, v)| (k.clone(), trimmed(v))).collect();
            for v in m.values() {
                stored_secrets::check(&state, Owner::Instance, v).await?;
            }
            Some(Some(state.secrets.encrypt_json(&m).map_err(ApiError::Internal)?))
        }
    };
    let value = serde_json::to_value(&overrides).map_err(|e| ApiError::Internal(e.into()))?;
    forgust_db::ai_review::set_instance(
        &state.db,
        &value,
        sealed.as_ref().map(|t| t.as_deref()),
        sealed_options.as_ref().map(|t| t.as_deref()),
    )
    .await?;
    let mut audit = value.clone();
    let what = |x: &Option<Option<String>>| match x {
        None => "kept",
        Some(None) => "removed",
        Some(Some(_)) => "changed",
    };
    audit["api_key"] = serde_json::json!(what(&sealed));
    audit["secret_options"] = match &s.secret_options {
        Some(m) if !m.is_empty() => serde_json::json!({ "set": m.keys().collect::<Vec<_>>() }),
        _ => serde_json::json!(what(&sealed_options)),
    };
    crate::services::audit(&state, &principal, "ai_review_instance_updated", None, audit, None).await;
    Ok(Json(admin_status(&state).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct AdminAiReviewModelsBody {
    pub base_url: String,
    /// A key to try; absent: the one saved.
    #[serde(default)]
    pub api_key: Option<String>,
    pub ca_pem: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct AdminAiReviewModels {
    pub models: Vec<String>,
}

/// The models the endpoint offers, asked from the server: a test of the
/// endpoint and the key before saving them.
#[utoipa::path(post, path = "/api/v1/admin/ai_review/models", request_body = AdminAiReviewModelsBody, responses((status = 200, body = AdminAiReviewModels)), tag = "ai_review")]
pub async fn admin_models(
    State(state): State<AppState>,
    Admin(..): Admin,
    Json(b): Json<AdminAiReviewModelsBody>,
) -> ApiResult<Json<AdminAiReviewModels>> {
    let base_url = b.base_url.trim();
    check_base_url(base_url)?;
    let key = match b.api_key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()) {
        Some(k) => {
            let owner = Owner::Instance;
            Some(stored_secrets::resolve(&state, owner, k).await.map_err(|e| ApiError::bad(format!("{e:#}")))?)
        }
        None => svc::api_key(&state).await.map_err(|e| ApiError::bad(format!("{e:#}")))?,
    };
    let models = svc::list_models(base_url, key.as_deref(), b.ca_pem.as_deref()).await.map_err(ApiError::bad)?;
    Ok(Json(AdminAiReviewModels { models }))
}
