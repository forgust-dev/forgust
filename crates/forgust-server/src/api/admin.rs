//! Instance administration.

use axum::Json;
use axum::extract::{Path, Query, State};
use forgust_db::audit::AuditEvent;
use forgust_db::settings::InstanceSettings;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use super::Paging;
use super::dto::UserDto;
use crate::auth::{Admin, Principal};
use crate::error::{ApiError, ApiResult};
use crate::services::{self, users};
use crate::state::AppState;

#[derive(Deserialize, ToSchema)]
pub struct ImageVersionsBody {
    /// An image as the settings take it, `registry/name:tag`: its registry is asked. The
    /// versions are of the same variant as its tag (`-full`, `-fips`).
    pub image: String,
    /// It is dependency updates' image: ask with the credentials saved there to pull it.
    #[serde(default)]
    pub renovate: bool,
}

#[derive(Serialize, ToSchema)]
pub struct ImageVersions {
    /// Tags, the newest version first.
    pub versions: Vec<String>,
    /// Older ones were left out.
    pub more: bool,
}

/// The versions its registry has of an image the instance's own jobs run in, asked from the server (administrators only).
#[utoipa::path(post, path = "/api/v1/admin/image_versions", request_body = ImageVersionsBody, responses((status = 200, body = ImageVersions)), tag = "admin")]
pub async fn image_versions(
    State(state): State<AppState>,
    Admin(_, principal): Admin,
    Json(b): Json<ImageVersionsBody>,
) -> ApiResult<Json<ImageVersions>> {
    let (versions, more) = services::image_versions::list(&state, &principal, &b.image, b.renovate).await?;
    Ok(Json(ImageVersions { versions, more }))
}

#[derive(Serialize, ToSchema)]
pub struct Overview {
    pub users: i64,
    pub version: String,
    pub blob_backend: String,
    pub cache_entries: u64,
    pub git_processes: usize,
    pub counts: forgust_db::admin::InstanceCounts,
    pub ci: forgust_db::admin::CiActivity,
    /// Projects with dependency updates on, and Renovate runs going on.
    pub renovate_projects: i64,
    pub renovate_runs: i64,
}

/// The admin dashboard: users, version, instance counts, CI and dependency update activity.
#[utoipa::path(get, path = "/api/v1/admin/overview", responses((status = 200, body = Overview)), tag = "admin")]
pub async fn overview(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<Overview>> {
    let (counts, ci, renovate_projects, renovate_runs) = tokio::try_join!(
        forgust_db::admin::counts(&state.db),
        forgust_db::admin::ci_activity(&state.db),
        forgust_db::renovate::enabled_count(&state.db),
        forgust_db::renovate::active_runs(&state.db, None),
    )?;
    Ok(Json(Overview {
        users: counts.users_active + counts.users_blocked,
        version: env!("CARGO_PKG_VERSION").into(),
        blob_backend: state.blobs.backend().into(),
        cache_entries: state.cache.entry_count(),
        git_processes: state.storage.catfile_processes(),
        counts,
        ci,
        renovate_projects,
        renovate_runs,
    }))
}

#[derive(Serialize, ToSchema)]
pub struct StorageOverview {
    /// `local` or `s3`.
    pub blob_backend: String,
    /// `s3://bucket` or the blobs directory.
    pub blob_location: String,
    /// The directory of the Git repositories: always on this server's disk,
    /// whatever the blob store is.
    pub repositories_location: String,
    pub kinds: forgust_db::admin::StorageKinds,
    pub total: i64,
    /// The code search index on this server's disk (None: code search is off).
    /// Counted in `total`.
    pub code_index: Option<CodeIndexStorage>,
    /// Largest first: what each keeps, LFS objects and image layers counted for every project using them.
    pub projects: Vec<forgust_db::admin::ProjectStorage>,
    /// Top-level groups and personal namespaces, largest first.
    pub namespaces: Vec<forgust_db::admin::GroupStorage>,
    /// Repositories not measured yet (sizes refresh after pushes and hourly).
    pub repositories_unmeasured: i64,
    /// The last listing of the blob store, if any.
    pub scan: Option<forgust_db::admin::BlobScan>,
    /// The storage quota of every top-level group and personal namespace
    /// without its own.
    pub default_quota: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct CodeIndexStorage {
    pub location: String,
    pub bytes: i64,
    pub files: i64,
    /// Projects in the index, of `projects_total`: the rest is waiting.
    pub projects: i64,
    pub projects_total: i64,
}

async fn code_index_storage(state: &AppState) -> ApiResult<Option<CodeIndexStorage>> {
    let Some(index) = state.code_index.clone() else { return Ok(None) };
    let projects = forgust_db::code_search::indexed_projects(&state.db, index.generation()).await?;
    let projects_total = forgust_db::admin::project_count(&state.db).await?;
    let (bytes, files) =
        tokio::task::spawn_blocking(move || (index.disk_bytes(), index.files().unwrap_or(0))).await.map_err(anyhow::Error::from)?;
    Ok(Some(CodeIndexStorage {
        location: state.cfg.code_index_dir().display().to_string(),
        bytes: bytes as i64,
        files: files as i64,
        projects,
        projects_total,
    }))
}

/// What the instance keeps, by kind and by project.
#[utoipa::path(get, path = "/api/v1/admin/storage", responses((status = 200, body = StorageOverview)), tag = "admin")]
pub async fn storage(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<StorageOverview>> {
    let (kinds, projects, namespaces, scan) = tokio::try_join!(
        forgust_db::admin::storage_kinds(&state.db),
        forgust_db::admin::largest_projects(&state.db, 25),
        forgust_db::admin::largest_namespaces(&state.db, 10),
        forgust_db::admin::blob_scan(&state.db),
    )?;
    let unmeasured = forgust_db::admin::stale_repository_sizes(&state.db, 10_000).await?.len() as i64;
    if unmeasured > 0 {
        // measured in the background (one job at a time); the page shows them later
        let mut conn = state.db.acquire().await?;
        state.jobs.enqueue(&mut conn, crate::jobs::MeasureRepositories.request()).await.map_err(ApiError::Internal)?;
    }
    let code_index = code_index_storage(&state).await?;
    let total = kinds.total();
    let b = &state.cfg.blobs;
    let blob_location =
        if state.blobs.backend() == "s3" { format!("s3://{}", b.s3_bucket) } else { state.cfg.blobs_dir().display().to_string() };
    Ok(Json(StorageOverview {
        blob_backend: state.blobs.backend().into(),
        blob_location,
        repositories_location: state.cfg.repos_dir().display().to_string(),
        kinds,
        total: total + code_index.as_ref().map_or(0, |c| c.bytes),
        code_index,
        projects,
        namespaces,
        repositories_unmeasured: unmeasured,
        scan,
        default_quota: forgust_db::quotas::default_quota(&state.db).await?,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct SetQuota {
    /// Bytes. For the instance default and projects: None or 0 for no quota.
    /// For a namespace: None for the instance default, 0 for no quota.
    pub bytes: Option<i64>,
}

fn valid_quota(b: Option<i64>) -> ApiResult<()> {
    if b.is_some_and(|b| b < 0) {
        return Err(ApiError::bad("a quota is a number of bytes (0 for none)"));
    }
    Ok(())
}

/// Then the banners and emails follow at once.
async fn quotas_changed(state: &AppState) {
    if let Err(e) = crate::services::quotas::measure(state).await {
        tracing::warn!("measuring quotas: {e:#}");
    }
}

/// The storage quota of each top-level group and personal namespace without its own.
#[utoipa::path(put, path = "/api/v1/admin/storage/quota", request_body = SetQuota, responses((status = 200)), tag = "admin")]
pub async fn set_default_quota(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Json(req): Json<SetQuota>,
) -> ApiResult<Json<serde_json::Value>> {
    valid_quota(req.bytes)?;
    let bytes = req.bytes.filter(|b| *b > 0);
    let previous = forgust_db::quotas::default_quota(&state.db).await?;
    forgust_db::quotas::set_default_quota(&state.db, bytes).await?;
    services::audit(
        &state,
        &p,
        "storage_quota_changed",
        None,
        json!({ "scope": "default", "bytes": bytes, "previous_bytes": previous }),
        None,
    )
    .await;
    quotas_changed(&state).await;
    Ok(Json(json!({ "bytes": bytes })))
}

/// Set the storage quota of a top-level group or personal namespace (none: the instance default, 0: no quota).
#[utoipa::path(put, path = "/api/v1/admin/namespaces/{id}/quota", request_body = SetQuota, responses((status = 200)), tag = "admin")]
pub async fn set_namespace_quota(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Path(id): Path<i64>,
    Json(req): Json<SetQuota>,
) -> ApiResult<Json<serde_json::Value>> {
    valid_quota(req.bytes)?;
    let ns = forgust_db::namespaces::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    if ns.parent_id.is_some() {
        return Err(ApiError::bad("quotas are set on top-level groups (a subgroup counts for its organization) or on projects"));
    }
    let previous = forgust_db::quotas::namespace_own_quota(&state.db, ns.id).await?;
    forgust_db::quotas::set_namespace_quota(&state.db, ns.id, req.bytes).await?;
    services::audit(
        &state,
        &p,
        "storage_quota_changed",
        Some(("namespace", ns.id)),
        json!({ "bytes": req.bytes, "previous_bytes": previous }),
        None,
    )
    .await;
    quotas_changed(&state).await;
    Ok(Json(json!({ "bytes": req.bytes })))
}

/// Set a project's storage quota (none or 0: no quota).
#[utoipa::path(put, path = "/api/v1/admin/projects/{id}/quota", request_body = SetQuota, responses((status = 200)), tag = "admin")]
pub async fn set_project_quota(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Path(id): Path<i64>,
    Json(req): Json<SetQuota>,
) -> ApiResult<Json<serde_json::Value>> {
    valid_quota(req.bytes)?;
    let proj = forgust_db::projects::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    let bytes = req.bytes.filter(|b| *b > 0);
    let previous = forgust_db::quotas::limits(&state.db, proj.id).await?.and_then(|l| l.project_quota);
    forgust_db::quotas::set_project_quota(&state.db, proj.id, bytes).await?;
    services::audit(
        &state,
        &p,
        "storage_quota_changed",
        Some(("project", proj.id)),
        json!({ "bytes": bytes, "previous_bytes": previous }),
        None,
    )
    .await;
    quotas_changed(&state).await;
    Ok(Json(json!({ "bytes": bytes })))
}

/// List the blob store by prefix in the background (one scan at a time).
#[utoipa::path(post, path = "/api/v1/admin/storage/scan", responses((status = 200)), tag = "admin")]
pub async fn scan_storage(State(state): State<AppState>, Admin(_, p): Admin) -> ApiResult<Json<serde_json::Value>> {
    let mut tx = state.db.begin().await?;
    if !forgust_db::admin::start_blob_scan(&mut *tx).await? {
        return Err(ApiError::conflict("a scan is already running"));
    }
    state.jobs.enqueue(&mut tx, crate::jobs::ScanBlobs.request()).await.map_err(ApiError::Internal)?;
    tx.commit().await?;
    services::audit(&state, &p, "blob_scan_started", None, json!({}), None).await;
    Ok(Json(json!({ "started": true })))
}

#[derive(Serialize, ToSchema)]
pub struct HealthCheck {
    pub name: String,
    /// ok, warn or fail
    pub status: String,
    pub detail: String,
    /// Milliseconds the check took, when it talks to something.
    pub millis: Option<u64>,
}

#[derive(Serialize, ToSchema)]
pub struct Health {
    pub checks: Vec<HealthCheck>,
}

fn check(name: &str, status: &str, detail: impl Into<String>, millis: Option<u64>) -> HealthCheck {
    HealthCheck { name: name.into(), status: status.into(), detail: detail.into(), millis }
}

/// Is every part of the instance working: database, blob store, secret storage, email, git, workers, runners,
/// backups.
#[utoipa::path(get, path = "/api/v1/admin/health", responses((status = 200, body = Health)), tag = "admin")]
pub async fn health(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<Health>> {
    use sqlx::Row;
    let mut checks = Vec::new();

    let t = std::time::Instant::now();
    match sqlx::query(
        "SELECT version() AS v, pg_database_size(current_database()) AS size,
                (SELECT count(*) FROM _sqlx_migrations) AS n, (SELECT max(version) FROM _sqlx_migrations) AS last",
    )
    .fetch_one(&state.db)
    .await
    {
        Ok(r) => {
            let v: String = r.try_get("v").unwrap_or_default();
            let size: i64 = r.try_get("size").unwrap_or(0);
            let n: i64 = r.try_get("n").unwrap_or(0);
            let last: Option<i64> = r.try_get("last").unwrap_or(None);
            let short = v.split(" on ").next().unwrap_or(&v).to_string();
            checks.push(check(
                "Database",
                "ok",
                format!("{short} · {} MB · {n} migrations, last {}", size / 1_048_576, last.unwrap_or(0)),
                Some(t.elapsed().as_millis() as u64),
            ));
        }
        Err(e) => checks.push(check("Database", "fail", forgust_db::admin::redact_error(&e.to_string()), None)),
    }

    // write, read and delete a small object
    let t = std::time::Instant::now();
    let key = format!(".health/{}", crate::crypto::random_token("probe_"));
    let probe = async {
        state.blobs.put_bytes(&key, bytes::Bytes::from_static(b"ok")).await?;
        let got = state.blobs.size(&key).await?;
        state.blobs.delete(&key).await?;
        anyhow::ensure!(got == Some(2), "the object read back has the wrong size");
        anyhow::Ok(())
    };
    match probe.await {
        Ok(()) => checks.push(check(
            "Blob store",
            "ok",
            format!("{}: wrote, read and deleted an object", state.blobs.backend()),
            Some(t.elapsed().as_millis() as u64),
        )),
        Err(e) => checks.push(check("Blob store", "fail", forgust_db::admin::redact_error(&e.to_string()), None)),
    }

    let t = std::time::Instant::now();
    match super::secret_storage::examine(&state).await {
        Ok(s) => {
            if let Some((status, detail)) = super::secret_storage::health(&s) {
                checks.push(check("Secret storage", status, detail, Some(t.elapsed().as_millis() as u64)));
            }
        }
        Err(_) => checks.push(check("Secret storage", "fail", "its state can't be read from the database", None)),
    }

    let smtp = &state.cfg.email.smtp_url;
    checks.push(if smtp.is_empty() {
        check("Email", "warn", "not configured: no password resets, confirmations or notifications", None)
    } else {
        let host = url::Url::parse(smtp).ok().and_then(|u| u.host_str().map(|h| format!("{}://{h}:{}", u.scheme(), u.port().unwrap_or(0))));
        check("Email", "ok", format!("{} (send a test email to check delivery)", host.unwrap_or_else(|| "configured".into())), None)
    });

    match tokio::process::Command::new("git").arg("--version").output().await {
        Ok(o) if o.status.success() => checks.push(check("Git", "ok", String::from_utf8_lossy(&o.stdout).trim().to_string(), None)),
        _ => checks.push(check("Git", "fail", "git does not run", None)),
    }

    // background jobs: is anything waiting much longer than it should?
    match sqlx::query(
        "SELECT count(*) FILTER (WHERE locked_at IS NULL AND attempts < max_attempts AND run_at < now()) AS due,
                min(run_at) FILTER (WHERE locked_at IS NULL AND attempts < max_attempts AND run_at < now()) AS oldest,
                count(*) FILTER (WHERE locked_at IS NULL AND attempts >= max_attempts AND updated_at > now() - interval '7 days') AS failed
           FROM graphile_worker.jobs",
    )
    .fetch_one(&state.db)
    .await
    {
        Ok(r) => {
            let due: i64 = r.try_get("due").unwrap_or(0);
            let failed: i64 = r.try_get("failed").unwrap_or(0);
            let oldest: Option<chrono::DateTime<chrono::Utc>> = r.try_get("oldest").unwrap_or(None);
            let late = oldest.map(|o| (chrono::Utc::now() - o).num_seconds()).unwrap_or(0);
            let status = if late > 600 {
                "fail"
            } else if late > 60 || failed > 0 {
                "warn"
            } else {
                "ok"
            };
            let mut d = format!("{due} due now");
            if late > 0 {
                d.push_str(&format!(", the oldest for {late} s"));
            }
            // the failures of the last 7 days: an old one fixed since does not stay a warning
            if failed > 0 {
                d.push_str(&format!(" · {failed} failed in the last 7 days"));
            }
            checks.push(check("Background jobs", status, d, None));
        }
        Err(e) => checks.push(check("Background jobs", "fail", forgust_db::admin::redact_error(&e.to_string()), None)),
    }

    match forgust_db::admin::ci_activity(&state.db).await {
        Ok(ci) => checks.push(check(
            "Runners",
            if ci.runners_online > 0 { "ok" } else { "warn" },
            format!("{} online of {} ({} paused) · {} jobs waiting", ci.runners_online, ci.runners, ci.runners_paused, ci.jobs_queued),
            None,
        )),
        Err(e) => checks.push(check("Runners", "fail", forgust_db::admin::redact_error(&e.to_string()), None)),
    }
    checks.push(backups_check(&state).await);
    Ok(Json(Health { checks }))
}

#[derive(Serialize, ToSchema)]
pub struct JobsOverview {
    pub queues: Vec<forgust_db::admin::TaskQueue>,
    /// Jobs out of attempts, newest first (at most 100).
    pub failed: Vec<forgust_db::admin::FailedJob>,
    /// The same, a group per task and error, the latest failure first (at most 100 groups).
    pub failed_groups: Vec<forgust_db::admin::FailedGroup>,
}

/// A group of failed jobs: `failed_groups`' task and key.
#[derive(Deserialize, ToSchema)]
pub struct FailedGroupRef {
    pub task: String,
    pub key: String,
}

/// How many jobs an action on a group took.
#[derive(Serialize, ToSchema)]
pub struct FailedGroupDone {
    pub count: i64,
}

/// Run every failed job of a group again now (not those a worker holds).
#[utoipa::path(post, path = "/api/v1/admin/jobs/failed/retry", request_body = FailedGroupRef, responses((status = 200, body = FailedGroupDone)), tag = "admin")]
pub async fn retry_failed(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Json(g): Json<FailedGroupRef>,
) -> ApiResult<Json<FailedGroupDone>> {
    let count = forgust_db::admin::retry_failed(&state.db, &g.task, &g.key).await?;
    if count > 0 {
        services::audit(&state, &p, "failed_jobs_retried", None, json!({ "task": g.task, "count": count }), None).await;
    }
    Ok(Json(FailedGroupDone { count }))
}

/// Drop every failed job of a group (not those a worker holds).
#[utoipa::path(post, path = "/api/v1/admin/jobs/failed/drop", request_body = FailedGroupRef, responses((status = 200, body = FailedGroupDone)), tag = "admin")]
pub async fn drop_failed(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Json(g): Json<FailedGroupRef>,
) -> ApiResult<Json<FailedGroupDone>> {
    let count = forgust_db::admin::drop_failed(&state.db, &g.task, &g.key).await?;
    if count > 0 {
        services::audit(&state, &p, "failed_jobs_dropped", None, json!({ "task": g.task, "count": count }), None).await;
    }
    Ok(Json(FailedGroupDone { count }))
}

/// Run a failed job again now.
#[utoipa::path(post, path = "/api/v1/admin/jobs/{job_id}/retry", responses((status = 200)), tag = "admin")]
pub async fn retry_job(State(state): State<AppState>, Admin(_, p): Admin, Path(id): Path<i64>) -> ApiResult<Json<serde_json::Value>> {
    if !forgust_db::admin::retry_job(&state.db, id).await? {
        return Err(ApiError::conflict("only a failed job a worker does not hold can be retried"));
    }
    services::audit(&state, &p, "job_retried", None, json!({ "job": id }), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// Drop a failed job.
#[utoipa::path(delete, path = "/api/v1/admin/jobs/{job_id}", responses((status = 204)), tag = "admin")]
pub async fn drop_job(State(state): State<AppState>, Admin(_, p): Admin, Path(id): Path<i64>) -> ApiResult<axum::http::StatusCode> {
    if !forgust_db::admin::drop_job(&state.db, id).await? {
        return Err(ApiError::conflict("only a failed job a worker does not hold can be dropped"));
    }
    services::audit(&state, &p, "job_dropped", None, json!({ "job": id }), None).await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// The tasks an administrator may run now: all the scheduled ones (`every_scheduled_task_can_be_run`), and
/// a few that run on demand only. The web app says them in its own words (`jobs.about` in admin.json).
const RUNNABLE: &[(&str, &str)] = &[
    ("job_leases", "Temporary credentials the secret storage made for jobs: renewed while they run, revoked once they ended"),
    ("ci_sweep", "CI housekeeping: stuck jobs, log archiving, expired artifacts, registry cleanup and garbage collection"),
    ("maintenance_sweep", "Repository maintenance (full repack of repositories pushed to) and repository sizes"),
    ("cleanup", "Expired sessions and tokens, idle git processes"),
    ("mirror_sweep", "Pull mirrors: those due for an update"),
    ("refresh_project_metrics", "Project metrics, for the projects that expose them"),
    ("measure_repositories", "Repository sizes for Storage"),
    ("reindex_code", "Code search: index every project again from its repository"),
    ("update_check", "Ask GitHub for the latest Forgust release (unless turned off in Settings)"),
    ("mirror_vulnerability_dbs", "Copy Trivy's vulnerability databases into this server (when mirroring is on in Security scanning)"),
];

#[derive(Serialize, ToSchema)]
pub struct Runnable {
    pub task: String,
    pub description: String,
    /// When it runs on its own, as a cron line (UTC); null for one that runs on demand only.
    pub schedule: Option<String>,
    /// When its schedule last queued it.
    pub last_scheduled_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// The tasks an administrator may run now, with when each runs on its own.
#[utoipa::path(get, path = "/api/v1/admin/tasks", responses((status = 200, body = [Runnable])), tag = "admin")]
pub async fn runnable(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<Vec<Runnable>>> {
    let last: std::collections::HashMap<_, _> = forgust_db::admin::last_scheduled(&state.db).await?.into_iter().collect();
    let tasks = RUNNABLE.iter().map(|(t, d)| Runnable {
        task: (*t).into(),
        description: (*d).into(),
        schedule: crate::jobs::schedule_of(t),
        last_scheduled_at: last.get(*t).copied(),
    });
    Ok(Json(tasks.collect()))
}

/// Run a task now (queued; at most one waits at a time).
#[utoipa::path(post, path = "/api/v1/admin/tasks/{task}", responses((status = 200)), tag = "admin")]
pub async fn run_task(State(state): State<AppState>, Admin(_, p): Admin, Path(task): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let Some((name, _)) = RUNNABLE.iter().find(|(t, _)| *t == task) else { return Err(ApiError::NotFound) };
    let req = crate::jobs::JobRequest {
        task: name,
        job_key: Some(format!("admin:{name}")),
        max_attempts: Some(1),
        payload: json!({}),
        ..Default::default()
    };
    let mut conn = state.db.acquire().await?;
    state.jobs.enqueue(&mut conn, req).await.map_err(ApiError::Internal)?;
    services::audit(&state, &p, "task_run", None, json!({ "task": name }), None).await;
    Ok(Json(json!({ "queued": true })))
}

#[derive(Deserialize, ToSchema)]
pub struct TestEmail {
    /// Default: the administrator's own address.
    #[serde(default)]
    pub to: Option<String>,
}

/// Send a test email now (not queued), so the answer says whether it left.
#[utoipa::path(post, path = "/api/v1/admin/health/email", request_body = TestEmail, responses((status = 200)), tag = "admin")]
pub async fn test_email(
    State(state): State<AppState>,
    Admin(me, p): Admin,
    Json(b): Json<TestEmail>,
) -> ApiResult<Json<serde_json::Value>> {
    services::accounts::require_email(&state)?;
    let to = b.to.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| me.email.clone());
    crate::services::paths::validate_email(&to)?;
    let email = crate::services::notify::Email {
        to: vec![to.clone()],
        subject: "Forgust test email".into(),
        body: format!("This is a test email from {}, sent by {} from Admin > Health.\n", state.cfg.server.external_url, me.username),
        ..Default::default()
    };
    state.mailer.send(&email).await.map_err(|e| ApiError::bad(format!("not sent: {}", forgust_db::admin::redact_error(&e.to_string()))))?;
    services::audit(&state, &p, "test_email_sent", None, json!({}), None).await;
    Ok(Json(json!({ "sent": to })))
}

/// The banner everyone sees (none when empty or ended). Public: signed-out pages show it too.
#[utoipa::path(get, path = "/api/v1/banner", responses((status = 200, body = Option<forgust_db::admin::Banner>)), tag = "admin")]
pub async fn banner(State(state): State<AppState>) -> ApiResult<Json<Option<forgust_db::admin::Banner>>> {
    let b = forgust_db::admin::banner(&state.db).await?;
    let live = !b.text.trim().is_empty() && b.until.is_none_or(|u| u > chrono::Utc::now());
    Ok(Json(live.then_some(b)))
}

/// The banner as set (also when ended), for the admin's form.
#[utoipa::path(get, path = "/api/v1/admin/banner", responses((status = 200, body = forgust_db::admin::Banner)), tag = "admin")]
pub async fn banner_settings(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<forgust_db::admin::Banner>> {
    Ok(Json(forgust_db::admin::banner(&state.db).await?))
}

/// Set the banner everyone sees: one line of at most 500 characters, tone info or warn, until an optional time.
#[utoipa::path(put, path = "/api/v1/admin/banner", request_body = forgust_db::admin::Banner, responses((status = 200, body = forgust_db::admin::Banner)), tag = "admin")]
pub async fn set_banner(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Json(b): Json<forgust_db::admin::Banner>,
) -> ApiResult<Json<forgust_db::admin::Banner>> {
    let text = b.text.trim().to_string();
    if text.chars().count() > 500 || text.contains('\n') {
        return Err(ApiError::bad("the banner is one line of at most 500 characters"));
    }
    if b.tone != "info" && b.tone != "warn" {
        return Err(ApiError::bad("tone is info or warn"));
    }
    let b = forgust_db::admin::Banner { text, tone: b.tone, until: b.until };
    let before = forgust_db::admin::banner(&state.db).await?;
    forgust_db::admin::set_banner(&state.db, &b).await?;
    services::audit(&state, &p, "banner_set", None, services::settings_change(&before, &b), None).await;
    Ok(Json(b))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Only those whose path or name matches.
    #[serde(default)]
    search: String,
    /// projects: size, activity (default) or name
    #[serde(default)]
    sort: String,
    #[serde(default = "first_page")]
    page: i64,
    #[serde(default = "per_page")]
    per_page: i64,
}

/// Every project, with what it keeps and how busy it is.
#[utoipa::path(get, path = "/api/v1/admin/projects", params(ListQuery), responses((status = 200, body = [forgust_db::admin::AdminProject])), tag = "admin")]
pub async fn projects(
    State(state): State<AppState>,
    Admin(..): Admin,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<forgust_db::admin::AdminProject>>> {
    let paging = Paging { page: q.page, per_page: q.per_page, search: q.search };
    Ok(Json(forgust_db::admin::projects(&state.db, &paging.search, &q.sort, paging.limit(), paging.offset()).await?))
}

/// Every group.
#[utoipa::path(get, path = "/api/v1/admin/groups", params(ListQuery), responses((status = 200, body = [forgust_db::admin::AdminGroup])), tag = "admin")]
pub async fn groups(
    State(state): State<AppState>,
    Admin(..): Admin,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<forgust_db::admin::AdminGroup>>> {
    let paging = Paging { page: q.page, per_page: q.per_page, search: q.search };
    Ok(Json(forgust_db::admin::groups(&state.db, &paging.search, paging.limit(), paging.offset()).await?))
}

/// Repack a project's repository now (full maintenance, queued with its pushes).
#[utoipa::path(post, path = "/api/v1/admin/projects/{id}/maintenance", responses((status = 200)), tag = "admin")]
pub async fn project_maintenance(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Path(id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    let proj = forgust_db::projects::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    let mut conn = state.db.acquire().await?;
    state
        .jobs
        .enqueue(&mut conn, crate::jobs::Maintenance { project_id: proj.id, full: true }.request())
        .await
        .map_err(ApiError::Internal)?;
    crate::jobs::refresh_repository_size(&state, proj.id).await;
    services::audit(&state, &p, "repository_maintenance", Some(("project", proj.id)), json!({}), None).await;
    Ok(Json(json!({ "queued": true })))
}

#[derive(Serialize, ToSchema)]
pub struct BackupEntry {
    /// `forgust-<UTC time>`
    pub name: String,
    pub bytes: u64,
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Its manifest is written (the last step): restorable with `forgust restore`.
    pub complete: bool,
    pub repositories: Option<usize>,
}

#[derive(Serialize, ToSchema)]
pub struct Backups {
    /// On the server (the volume behind `server.data_dir`).
    pub location: String,
    /// A backup is queued or running.
    pub running: bool,
    pub backups: Vec<BackupEntry>,
}

fn valid_backup_name(name: &str) -> bool {
    name.starts_with("forgust-") && name.len() < 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The backups in `backups_dir()`, the newest first.
async fn list_backups(state: &AppState) -> ApiResult<Vec<BackupEntry>> {
    let dir = state.cfg.backups_dir();
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !valid_backup_name(&name) || !e.path().is_dir() {
                continue;
            }
            let manifest: Option<crate::backup::Manifest> =
                std::fs::read(e.path().join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
            out.push(BackupEntry {
                bytes: crate::services::quotas::dir_bytes(&e.path()),
                created_at: manifest.as_ref().map(|m| m.created_at),
                complete: manifest.is_some(),
                repositories: manifest.map(|m| m.projects.len()),
                name,
            });
        }
        out.sort_by(|a, b| b.name.cmp(&a.name));
        out
    })
    .await
    .map_err(|e| ApiError::Internal(e.into()))
}

/// A backup older than this is worth a warning: what was written since would be lost.
const BACKUP_STALE_DAYS: i64 = 7;

/// How backups go: the last one failed (and none worked since), none was ever made, the newest is
/// over a week old, or the newest and its size.
async fn backups_check(state: &AppState) -> HealthCheck {
    let day = |t: chrono::DateTime<chrono::Utc>| t.format("%Y-%m-%d %H:%M UTC").to_string();
    let list = match list_backups(state).await {
        Ok(l) => l,
        Err(e) => return check("Backups", "fail", format!("{} cannot be read: {e:?}", state.cfg.backups_dir().display()), None),
    };
    let newest = list.iter().filter_map(|b| Some((b.created_at?, b.bytes))).max_by_key(|(at, _)| *at);
    let failed = forgust_db::admin::last_failed(&state.db, "backup").await.ok().flatten();
    match (failed, newest) {
        (Some(f), newest) if newest.is_none_or(|(at, _)| f.updated_at > at) => {
            let mut d = format!("the last one failed, {}: {}", day(f.updated_at), f.error);
            if let Some((at, _)) = newest {
                d.push_str(&format!(" · the newest that worked is from {}", day(at)));
            }
            check("Backups", "fail", d, None)
        }
        (_, None) => check("Backups", "warn", "none yet: start one in Admin > Backups, or run `forgust backup`", None),
        (_, Some((at, bytes))) => {
            let days = (chrono::Utc::now() - at).num_days();
            if days > BACKUP_STALE_DAYS {
                check("Backups", "warn", format!("the newest is {days} days old ({})", day(at)), None)
            } else {
                check("Backups", "ok", format!("the newest is from {}, {}", day(at), crate::services::quotas::bytes(bytes as i64)), None)
            }
        }
    }
}

/// Backups made from here (the database and the repositories; not the blob store).
#[utoipa::path(get, path = "/api/v1/admin/backups", responses((status = 200, body = Backups)), tag = "admin")]
pub async fn backups(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<Backups>> {
    let list = list_backups(&state).await?;
    let running = forgust_db::admin::is_active(&state.db, "backup").await.unwrap_or(false);
    Ok(Json(Backups { location: state.cfg.backups_dir().display().to_string(), running, backups: list }))
}

/// Back up the database and every repository now, in the background.
#[utoipa::path(post, path = "/api/v1/admin/backups", responses((status = 200)), tag = "admin")]
pub async fn start_backup(State(state): State<AppState>, Admin(_, p): Admin) -> ApiResult<Json<serde_json::Value>> {
    let mut conn = state.db.acquire().await?;
    state.jobs.enqueue(&mut conn, crate::jobs::Backup.request()).await.map_err(ApiError::Internal)?;
    services::audit(&state, &p, "backup_started", None, json!({}), None).await;
    Ok(Json(json!({ "queued": true })))
}

/// Delete a backup made from here.
#[utoipa::path(delete, path = "/api/v1/admin/backups/{name}", responses((status = 204)), tag = "admin")]
pub async fn delete_backup(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Path(name): Path<String>,
) -> ApiResult<axum::http::StatusCode> {
    if !valid_backup_name(&name) {
        return Err(ApiError::NotFound);
    }
    let path = state.cfg.backups_dir().join(&name);
    if !path.is_dir() {
        return Err(ApiError::NotFound);
    }
    tokio::fs::remove_dir_all(&path).await.map_err(|e| ApiError::Internal(e.into()))?;
    services::audit(&state, &p, "backup_deleted", None, json!({ "name": name }), None).await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// The background job queue.
#[utoipa::path(get, path = "/api/v1/admin/jobs", responses((status = 200, body = JobsOverview)), tag = "admin")]
pub async fn jobs(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<JobsOverview>> {
    let (queues, failed, failed_groups) = tokio::try_join!(
        forgust_db::admin::job_queues(&state.db),
        forgust_db::admin::failed_jobs(&state.db, 100),
        forgust_db::admin::failed_groups(&state.db, 100)
    )?;
    Ok(Json(JobsOverview { queues, failed, failed_groups }))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UserQuery {
    /// all (people), admins, blocked, external, unconfirmed, two_factor_off, bots
    #[serde(default)]
    filter: String,
    #[serde(default)]
    search: String,
    #[serde(default = "first_page")]
    page: i64,
    #[serde(default = "per_page")]
    per_page: i64,
}

fn first_page() -> i64 {
    1
}
fn per_page() -> i64 {
    50
}

/// List users, by filter and search (administrators only).
#[utoipa::path(get, path = "/api/v1/admin/users", params(UserQuery), responses((status = 200, body = [forgust_db::admin::AdminUser])), tag = "admin")]
pub async fn users(
    State(state): State<AppState>,
    Admin(..): Admin,
    Query(q): Query<UserQuery>,
) -> ApiResult<Json<Vec<forgust_db::admin::AdminUser>>> {
    let paging = Paging { page: q.page, per_page: q.per_page, search: q.search };
    Ok(Json(forgust_db::admin::users(&state.db, &paging.search, &q.filter, paging.limit(), paging.offset()).await?))
}

/// A person an administrator acts on (not a bot: bots have their own owners).
async fn person(state: &AppState, id: i64) -> ApiResult<forgust_db::users::User> {
    let u = forgust_db::users::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    if u.is_bot() {
        return Err(ApiError::bad("bots are managed where they belong (project, group or dependency updates)"));
    }
    Ok(u)
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeleteUserQuery {
    /// Delete their personal projects too (else they block the deletion).
    #[serde(default)]
    delete_projects: bool,
}

/// Delete a person. What they wrote (merge requests, issues, comments, pipelines)
/// stays, without its author; their memberships, keys, tokens, approvals and
/// to-dos go. Refused for yourself, the only Owner of a group, and while they
/// have personal projects (unless those go too).
#[utoipa::path(delete, path = "/api/v1/admin/users/{id}", params(DeleteUserQuery), responses((status = 200)), tag = "admin")]
pub async fn delete_user(
    State(state): State<AppState>,
    Admin(me, p): Admin,
    Path(id): Path<i64>,
    Query(q): Query<DeleteUserQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let u = person(&state, id).await?;
    if u.id == me.id {
        return Err(ApiError::bad("you cannot delete your own account here"));
    }
    if u.is_admin && u.state == "active" && forgust_db::admin::active_admins(&state.db).await? <= 1 {
        return Err(ApiError::conflict("this is the last administrator"));
    }
    keep_an_admin_through_a_provider(&state, u.id).await?;
    let groups = forgust_db::admin::sole_owned_groups(&state.db, u.id).await?;
    if !groups.is_empty() {
        return Err(ApiError::conflict(format!(
            "{} is the only Owner of {}: make someone else Owner first",
            u.username,
            groups.join(", ")
        )));
    }
    let projects = forgust_db::admin::personal_projects(&state.db, u.id).await?;
    if !projects.is_empty() && !q.delete_projects {
        return Err(ApiError::conflict(format!(
            "{} has personal projects ({}): transfer them, or delete them with the account",
            u.username,
            projects.iter().map(|(_, path)| path.as_str()).collect::<Vec<_>>().join(", ")
        )));
    }
    for (pid, _) in &projects {
        if let Some(proj) = forgust_db::projects::find(&state.db, *pid).await? {
            crate::services::projects::delete(&state, &p, &proj).await?;
        }
    }
    let mut tx = state.db.begin().await?;
    forgust_db::admin::delete_user(&mut tx, u.id).await?;
    tx.commit().await?;
    if u.avatar_at.is_some()
        && let Err(e) = state.blobs.delete(&format!("avatars/user/{}.png", u.id)).await
    {
        tracing::warn!(user = u.id, error = %e, "avatar not deleted");
    }
    services::audit(&state, &p, "user_deleted", Some(("user", u.id)), json!({ "projects_deleted": projects.len() }), None).await;
    Ok(Json(json!({ "deleted": u.username, "projects_deleted": projects.len() })))
}

/// Turn two-factor authentication off (a lost authenticator or security key):
/// the app, the recovery codes, security keys and passkeys go, and their
/// sessions end. They sign in with their password and set it up again.
#[utoipa::path(post, path = "/api/v1/admin/users/{id}/reset_two_factor", responses((status = 200)), tag = "admin")]
pub async fn reset_two_factor(
    State(state): State<AppState>,
    Admin(me, p): Admin,
    Path(id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    own_ways_in(&me, &p, id)?;
    let u = person(&state, id).await?;
    let mut tx = state.db.begin().await?;
    // security keys and passkeys too: whatever was lost may be among them
    forgust_db::users::clear_second_factors(&mut tx, u.id).await?;
    // whoever holds a session of theirs (the lost device) is signed out too
    if u.id != me.id {
        forgust_db::sessions::delete_for_user(&mut *tx, u.id).await?;
    }
    tx.commit().await?;
    services::audit(&state, &p, "two_factor_reset", Some(("user", u.id)), json!({}), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// End every session of a user (they sign in again).
#[utoipa::path(post, path = "/api/v1/admin/users/{id}/sign_out", responses((status = 200)), tag = "admin")]
pub async fn sign_out(State(state): State<AppState>, Admin(me, p): Admin, Path(id): Path<i64>) -> ApiResult<Json<serde_json::Value>> {
    let u = person(&state, id).await?;
    if u.id == me.id {
        return Err(ApiError::bad("sign yourself out from your profile instead"));
    }
    let n = forgust_db::sessions::delete_for_user(&state.db, u.id).await?;
    services::audit(&state, &p, "sessions_revoked", Some(("user", u.id)), json!({ "count": n }), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// A user's live browser sessions, latest activity first (impersonations
/// included, with the administrator's id).
#[utoipa::path(get, path = "/api/v1/admin/users/{id}/sessions", responses((status = 200, body = Vec<forgust_db::sessions::ActiveSession>)), tag = "admin")]
pub async fn user_sessions(
    State(state): State<AppState>,
    Admin(..): Admin,
    Path(id): Path<i64>,
) -> ApiResult<Json<Vec<forgust_db::sessions::ActiveSession>>> {
    let u = person(&state, id).await?;
    Ok(Json(forgust_db::sessions::list_for_user(&state.db, u.id).await?))
}

/// End one browser session of a user (a lost or shared device).
#[utoipa::path(delete, path = "/api/v1/admin/users/{id}/sessions/{session_id}", responses((status = 200), (status = 404)), tag = "admin")]
pub async fn revoke_user_session(
    State(state): State<AppState>,
    Admin(me, p): Admin,
    Path((id, session_id)): Path<(i64, i64)>,
) -> ApiResult<Json<serde_json::Value>> {
    let u = person(&state, id).await?;
    if u.id == me.id {
        return Err(ApiError::bad("sign out your own sessions from your profile instead"));
    }
    if !forgust_db::sessions::delete_one(&state.db, u.id, session_id).await? {
        return Err(ApiError::NotFound);
    }
    services::audit(&state, &p, "session_revoked", Some(("user", u.id)), json!({ "session_id": session_id }), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// Revoke every personal access token of a user.
#[utoipa::path(post, path = "/api/v1/admin/users/{id}/revoke_tokens", responses((status = 200)), tag = "admin")]
pub async fn revoke_tokens(State(state): State<AppState>, Admin(_, p): Admin, Path(id): Path<i64>) -> ApiResult<Json<serde_json::Value>> {
    let u = person(&state, id).await?;
    let n = forgust_db::tokens::revoke_all_pats(&state.db, u.id).await?;
    services::audit(&state, &p, "tokens_revoked", Some(("user", u.id)), json!({ "count": n }), None).await;
    Ok(Json(json!({ "revoked": n })))
}

#[derive(Deserialize, ToSchema)]
pub struct LinkIdentity {
    /// A configured provider (`[oidc.<name>]`).
    pub provider: String,
    /// Who they are there: the `sub` claim of the provider's ID tokens.
    pub subject: String,
}

/// Link a provider identity to someone's account, for them (they can also do
/// it themselves, from their settings).
#[utoipa::path(post, path = "/api/v1/admin/users/{id}/identities", request_body = LinkIdentity, responses((status = 200)), tag = "admin")]
pub async fn link_identity(
    State(state): State<AppState>,
    Admin(me, p): Admin,
    Path(id): Path<i64>,
    Json(req): Json<LinkIdentity>,
) -> ApiResult<Json<serde_json::Value>> {
    own_ways_in(&me, &p, id)?;
    let u = person(&state, id).await?;
    let subject = req.subject.trim();
    if !state.oidc.providers.contains_key(&req.provider) {
        return Err(ApiError::bad("no such sign-in provider"));
    }
    if subject.is_empty() || subject.len() > 255 {
        return Err(ApiError::bad("the subject is the provider's identifier of the person (its `sub` claim)"));
    }
    use forgust_db::users::Linked;
    match forgust_db::users::link_identity(&state.db, u.id, &req.provider, subject).await? {
        Linked::Done => {}
        Linked::AlreadyYours | Linked::ProviderTaken => {
            return Err(ApiError::conflict(format!("{} is already linked to this provider; unlink it first", u.username)));
        }
        Linked::IdentityTaken => return Err(ApiError::conflict("this identity is already linked to an account")),
    }
    services::audit(&state, &p, "identity_linked", Some(("user", u.id)), json!({ "provider": req.provider }), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// Unlink a provider from someone's account: they no longer sign in through it.
#[utoipa::path(delete, path = "/api/v1/admin/users/{id}/identities/{provider}", responses((status = 200)), tag = "admin")]
pub async fn unlink_identity(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Path((id, provider)): Path<(i64, String)>,
) -> ApiResult<Json<serde_json::Value>> {
    let u = person(&state, id).await?;
    let mut tx = state.db.begin().await?;
    if forgust_db::users::remove_identities(&mut *tx, u.id, &provider).await? == 0 {
        return Err(ApiError::NotFound);
    }
    // as the account is left: their other providers may still let them in
    if !forgust_db::settings::local_sign_in(&mut *tx).await? && admins_through_providers(&state, &mut tx, None).await? == 0 {
        return Err(ApiError::conflict(LAST_ADMIN_THROUGH_A_PROVIDER));
    }
    tx.commit().await?;
    services::audit(&state, &p, "identity_unlinked", Some(("user", u.id)), json!({ "provider": provider }), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// Email the confirmation link again (to the new address when one waits).
#[utoipa::path(post, path = "/api/v1/admin/users/{id}/resend_confirmation", responses((status = 200)), tag = "admin")]
pub async fn resend_confirmation(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Path(id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    services::accounts::require_email(&state)?;
    let u = person(&state, id).await?;
    let to = match (&u.unconfirmed_email, u.email_verified_at) {
        (Some(new), _) => new.clone(),
        (None, None) => u.email.clone(),
        (None, Some(_)) => return Err(ApiError::conflict("this address is already confirmed")),
    };
    crate::services::accounts::send_confirmation(&state, &u, &to).await?;
    services::audit(&state, &p, "confirmation_resent", Some(("user", u.id)), json!({}), None).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, ToSchema)]
pub struct ConfirmUserEmail {
    /// The address the administrator saw and vouches for: refused when the
    /// account's is another one by now.
    pub email: String,
}

/// Confirm the account's address without a link: the administrator vouches
/// that it is the user's (an instance without email has no other way).
#[utoipa::path(post, path = "/api/v1/admin/users/{id}/confirm_email", request_body = ConfirmUserEmail, responses((status = 200)), tag = "admin")]
pub async fn confirm_email(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Path(id): Path<i64>,
    Json(req): Json<ConfirmUserEmail>,
) -> ApiResult<Json<serde_json::Value>> {
    let u = person(&state, id).await?;
    if !u.email.eq_ignore_ascii_case(req.email.trim()) {
        return Err(ApiError::conflict(format!("their address is now {}: look again before confirming it", u.email)));
    }
    if u.email_verified() {
        return Err(ApiError::conflict("this address is already confirmed"));
    }
    let mut tx = state.db.begin().await?;
    forgust_db::users::set_email_verified(&mut *tx, u.id).await?;
    // a link sent for it has nothing left to confirm (one for a new address stays)
    if u.unconfirmed_email.is_none() {
        forgust_db::users::delete_tokens(&mut *tx, u.id, "email").await?;
    }
    tx.commit().await?;
    services::audit(&state, &p, "email_confirmed", Some(("user", u.id)), json!({ "by": "administrator" }), None).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateUser {
    pub username: String,
    pub email: String,
    #[serde(default)]
    pub name: String,
    pub password: Option<String>,
    #[serde(default)]
    pub is_admin: bool,
}

/// Create a user (administrators only); their email counts as confirmed.
#[utoipa::path(post, path = "/api/v1/admin/users", request_body = CreateUser, responses((status = 200, body = UserDto)), tag = "admin")]
pub async fn create_user(State(state): State<AppState>, Admin(_, p): Admin, Json(req): Json<CreateUser>) -> ApiResult<Json<UserDto>> {
    if req.password.as_deref().is_some_and(|pw| !pw.is_empty()) {
        crate::api::auth::require_local_sign_in(&state).await?;
    }
    let mut tx = state.db.begin().await?;
    let u = users::create(
        &mut tx,
        users::CreateUser {
            username: &req.username,
            email: &req.email,
            name: &req.name,
            password: req.password.as_deref(),
            is_admin: req.is_admin,
            email_verified: true,
        },
    )
    .await?;
    tx.commit().await?;
    services::audit(&state, &p, "user_created", Some(("user", u.id)), json!({ "admin": u.is_admin }), None).await;
    Ok(Json(UserDto::from(&u, true)))
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateUser {
    pub is_admin: Option<bool>,
    /// External people see only what they are a member of.
    pub is_external: Option<bool>,
    /// `active` or `blocked`.
    pub state: Option<String>,
    pub password: Option<String>,
    /// A new address, confirmed at once: the administrator vouches for it
    /// (the only way to a confirmed address on an instance without email).
    pub email: Option<String>,
}

/// An administrator's own ways in (password, email, second factors, linked
/// sign-in providers) change from their own browser session, like anyone's: a token made for the admin
/// API must not be able to take the account over.
fn own_ways_in(me: &forgust_db::users::User, p: &Principal, id: i64) -> ApiResult<()> {
    if id == me.id && !matches!(p, Principal::User { scopes: None, .. }) {
        return Err(ApiError::forbidden(
            "your own password, email, two-factor authentication and sign-in providers change from a browser session, not with a token",
        ));
    }
    Ok(())
}

/// Change a user's admin rights, external flag, state (active or blocked), password or email (confirmed at once); blocking or a new password ends their sessions.
#[utoipa::path(put, path = "/api/v1/admin/users/{id}", request_body = UpdateUser, responses((status = 200, body = UserDto)), tag = "admin")]
pub async fn update_user(
    State(state): State<AppState>,
    Admin(me, p): Admin,
    Path(id): Path<i64>,
    Json(mut req): Json<UpdateUser>,
) -> ApiResult<Json<UserDto>> {
    let u = forgust_db::users::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    // the form sends every field: what it leaves as it is is no change (no
    // write, no event)
    req.is_admin = req.is_admin.filter(|a| *a != u.is_admin);
    req.state = req.state.filter(|s| *s != u.state);
    req.is_external = req.is_external.filter(|e| *e != u.is_external);
    req.email = req.email.filter(|e| !e.trim().eq_ignore_ascii_case(&u.email));
    if req.email.is_some() || req.password.is_some() {
        own_ways_in(&me, &p, id)?;
    }
    // as the request leaves the account, before changing any of it
    if req.is_admin.unwrap_or(u.is_admin)
        && req.is_external.unwrap_or(u.is_external)
        && (req.is_admin.is_some() || req.is_external.is_some())
    {
        return Err(ApiError::bad("administrators cannot be external"));
    }
    if req.is_admin == Some(false) || req.state.as_deref() == Some("blocked") {
        keep_an_admin_through_a_provider(&state, id).await?;
    }
    if let Some(admin) = req.is_admin {
        if u.id == me.id && !admin {
            return Err(ApiError::bad("you cannot remove your own admin rights"));
        }
        if u.is_bot() && admin {
            return Err(ApiError::bad("bots cannot be administrators"));
        }
        forgust_db::users::set_admin(&state.db, id, admin).await?;
        services::audit(&state, &p, if admin { "admin_granted" } else { "admin_revoked" }, Some(("user", id)), json!({}), None).await;
    }
    if let Some(s) = req.state.as_deref() {
        if s != "active" && s != "blocked" {
            return Err(ApiError::bad("state must be active or blocked"));
        }
        if u.id == me.id && s == "blocked" {
            return Err(ApiError::bad("you cannot block yourself"));
        }
        forgust_db::users::set_state(&state.db, id, s).await?;
        if s == "blocked" {
            forgust_db::sessions::delete_for_user(&state.db, id).await?;
            crate::ci::pipeline::cancel_jobs_of(&state, id).await?;
        }
        let action = if s == "blocked" { "user_blocked" } else { "user_unblocked" };
        services::audit(&state, &p, action, Some(("user", id)), json!({ "previous_state": u.state }), None).await;
    }
    if let Some(ext) = req.is_external {
        if u.is_bot() {
            return Err(ApiError::bad("bots cannot be external"));
        }
        forgust_db::admin::set_external(&state.db, id, ext).await?;
        let action = if ext { "user_made_external" } else { "user_made_internal" };
        services::audit(&state, &p, action, Some(("user", id)), json!({}), None).await;
    }
    if let Some(email) = req.email.as_deref().map(str::trim) {
        if u.is_bot() {
            return Err(ApiError::bad("bots have no address of their own"));
        }
        services::paths::validate_email(email)?;
        if !email.eq_ignore_ascii_case(&u.email) && forgust_db::user_emails::reserved_by(&state.db, email).await? == Some(u.id) {
            return Err(ApiError::conflict("this is one of their other addresses: remove it from there first"));
        }
        services::accounts::set_email(&state, &p, &u, email, true).await?;
        // the old inbox hears of it (nothing is sent without email)
        services::notify::send_to(
            &state,
            &u.email,
            "Your email address was changed",
            &format!(
                "Hello {},\n\nAn administrator moved your Forgust account to {email}. Emails go there from now on.\n\nIf you did not expect this, ask an administrator.\n",
                u.username
            ),
        )
        .await;
    }
    if let Some(pw) = req.password.as_deref() {
        crate::api::auth::require_local_sign_in(&state).await?;
        users::validate_password(pw)?;
        forgust_db::users::set_password(&state.db, id, &crate::crypto::hash_password_gated(pw).await?).await?;
        // whoever was signed in with the old password is not anymore, and an address they asked
        // for does not take over the account
        forgust_db::users::set_unconfirmed_email(&state.db, id, None).await?;
        forgust_db::sessions::delete_for_user(&state.db, id).await?;
        services::audit(&state, &p, "password_reset", Some(("user", id)), json!({}), None).await;
    }
    let u = forgust_db::users::find(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(UserDto::from(&u, true)))
}

/// Why an administrator who signs in through a provider is kept, while
/// password sign-in is off.
const LAST_ADMIN_THROUGH_A_PROVIDER: &str =
    "with password sign-in off, this is the last administrator who signs in through a provider: nobody could sign in to administer";

/// Administrators who sign in through a configured provider, but for `except`.
async fn admins_through_providers(state: &AppState, tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, except: Option<i64>) -> ApiResult<i64> {
    let providers: Vec<String> = state.oidc.providers.keys().cloned().collect();
    Ok(forgust_db::admin::admins_through(&mut **tx, &providers, except).await?)
}

/// With password sign-in off, never `user`'s rights, access or account taken
/// away when no other administrator signs in through a provider.
async fn keep_an_admin_through_a_provider(state: &AppState, user: i64) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    if forgust_db::settings::local_sign_in(&mut *tx).await? {
        return Ok(());
    }
    let through_any = admins_through_providers(state, &mut tx, None).await?;
    let without = admins_through_providers(state, &mut tx, Some(user)).await?;
    // only when it is one of them, the last
    if through_any > 0 && without == 0 {
        return Err(ApiError::conflict(LAST_ADMIN_THROUGH_A_PROVIDER));
    }
    Ok(())
}

/// The instance settings (sign-up, personal projects, default branch, MCP,
/// update check, session policy).
#[utoipa::path(get, path = "/api/v1/admin/settings", responses((status = 200, body = InstanceSettings)), tag = "admin")]
pub async fn settings(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<InstanceSettings>> {
    Ok(Json(forgust_db::settings::get(&state.db).await?))
}

/// The instance settings to save. A switch left out keeps its value: a client
/// that predates it (or a script) does not turn it back on.
#[derive(Deserialize, ToSchema)]
pub struct UpdateInstanceSettings {
    pub signup_enabled: bool,
    pub allow_personal_projects: bool,
    pub default_branch_name: String,
    pub mcp_enabled: Option<bool>,
    pub mcp_code_mode: Option<bool>,
    /// Calls kept per MCP token (each assistant's history, 7 days at most): 10 to 100,000.
    pub mcp_calls_kept: Option<i32>,
    pub update_check_enabled: Option<bool>,
    pub install_card_enabled: Option<bool>,
    pub auto_confirm_emails: Option<bool>,
    /// Minutes without a request before a browser session ends: 0 (never) or
    /// 15 to 43,200. Applies to sessions already open.
    pub session_idle_timeout_minutes: Option<i32>,
    /// Hours from sign-in before a browser session ends: 1 to 8,760. A shorter
    /// one applies to sessions already open; a longer one to new sign-ins.
    pub session_max_lifetime_hours: Option<i32>,
    pub show_version_signed_out: Option<bool>,
    /// Sign-in with a password or a passkey. Off only while an administrator
    /// signs in through a provider; `forgust admin local-sign-in on` turns it back on.
    pub local_sign_in: Option<bool>,
}

/// Save the instance settings; a switch left out keeps its value.
#[utoipa::path(put, path = "/api/v1/admin/settings", request_body = UpdateInstanceSettings, responses((status = 200, body = InstanceSettings)), tag = "admin")]
pub async fn update_settings(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Json(req): Json<UpdateInstanceSettings>,
) -> ApiResult<Json<InstanceSettings>> {
    if !forgust_storage::validate_rev(&req.default_branch_name) {
        return Err(ApiError::bad("invalid default branch name"));
    }
    use forgust_db::settings::{SESSION_IDLE_MINUTES, SESSION_MAX_HOURS};
    if let Some(m) = req.session_idle_timeout_minutes
        && m != 0
        && !SESSION_IDLE_MINUTES.contains(&m)
    {
        return Err(ApiError::bad(format!(
            "the idle timeout is 0 (none) or {} to {} minutes",
            SESSION_IDLE_MINUTES.start(),
            SESSION_IDLE_MINUTES.end()
        )));
    }
    if let Some(h) = req.session_max_lifetime_hours
        && !SESSION_MAX_HOURS.contains(&h)
    {
        return Err(ApiError::bad(format!(
            "the maximum session lifetime is {} to {} hours",
            SESSION_MAX_HOURS.start(),
            SESSION_MAX_HOURS.end()
        )));
    }
    if let Some(n) = req.mcp_calls_kept
        && !forgust_db::settings::MCP_CALLS_KEPT.contains(&n)
    {
        let r = forgust_db::settings::MCP_CALLS_KEPT;
        return Err(ApiError::bad(format!("the calls kept per assistant are {} to {}", r.start(), r.end())));
    }
    // one save at a time: a switch left out keeps what the last save wrote,
    // not what this one read before another save landed
    let mut tx = state.db.begin().await?;
    let before = forgust_db::settings::get_for_update(&mut *tx).await?;
    let after = InstanceSettings {
        signup_enabled: req.signup_enabled,
        allow_personal_projects: req.allow_personal_projects,
        default_branch_name: req.default_branch_name,
        mcp_enabled: req.mcp_enabled.unwrap_or(before.mcp_enabled),
        mcp_code_mode: req.mcp_code_mode.unwrap_or(before.mcp_code_mode),
        mcp_calls_kept: req.mcp_calls_kept.unwrap_or(before.mcp_calls_kept),
        update_check_enabled: req.update_check_enabled.unwrap_or(before.update_check_enabled),
        install_card_enabled: req.install_card_enabled.unwrap_or(before.install_card_enabled),
        auto_confirm_emails: req.auto_confirm_emails.unwrap_or(before.auto_confirm_emails),
        session_idle_timeout_minutes: req.session_idle_timeout_minutes.unwrap_or(before.session_idle_timeout_minutes),
        session_max_lifetime_hours: req.session_max_lifetime_hours.unwrap_or(before.session_max_lifetime_hours),
        show_version_signed_out: req.show_version_signed_out.unwrap_or(before.show_version_signed_out),
        local_sign_in: req.local_sign_in.unwrap_or(before.local_sign_in),
    };
    // off: never without an administrator who signs in through a provider
    if before.local_sign_in && !after.local_sign_in && admins_through_providers(&state, &mut tx, None).await? == 0 {
        return Err(ApiError::bad(
            "link a provider to an administrator first (under Your settings > Password & 2FA): with password and passkey sign-in off, nobody else could sign in to administer",
        ));
    }
    forgust_db::settings::update(&mut *tx, &after).await?;
    tx.commit().await?;
    services::audit(&state, &p, "instance_settings_updated", None, services::settings_change(&before, &after), None).await;
    // turned (back) on: hear of the latest release now, not at the next 6-hourly check
    if after.update_check_enabled
        && !before.update_check_enabled
        && let Err(e) = services::updates::queue_check(&state).await
    {
        tracing::warn!(error = %e, "could not queue the release check");
    }
    Ok(Json(after))
}

#[derive(Serialize, ToSchema)]
pub struct UpdateStatus {
    pub current: String,
    /// The latest release on GitHub, when it is newer than this one and the check is on.
    pub available: Option<String>,
    /// Its release notes, when GitHub gave them.
    pub url: Option<String>,
}

/// Whether a newer Forgust release is out.
#[utoipa::path(get, path = "/api/v1/admin/update", responses((status = 200, body = UpdateStatus)), tag = "admin")]
pub async fn update_status(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<UpdateStatus>> {
    let current = env!("CARGO_PKG_VERSION");
    let (available, url) = match services::updates::latest(&state).await? {
        Some(l) if services::updates::newer(current, &l.version) => (Some(l.version), l.url),
        _ => (None, None),
    };
    Ok(Json(UpdateStatus { current: current.into(), available, url }))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditQuery {
    /// Only events on this kind of target (`user`, `project`, ...).
    target_type: Option<String>,
    /// Only events on this target.
    target_id: Option<i64>,
    /// Only events older than this event id (the next page).
    before: Option<i64>,
}

/// The audit log, newest first (200 events), optionally for one target and before an event id.
#[utoipa::path(get, path = "/api/v1/admin/audit", params(AuditQuery), responses((status = 200, body = [AuditEvent])), tag = "admin")]
pub async fn audit(State(state): State<AppState>, Admin(..): Admin, Query(q): Query<AuditQuery>) -> ApiResult<Json<Vec<AuditEvent>>> {
    Ok(Json(forgust_db::audit::list(&state.db, q.target_type.as_deref(), q.target_id, 200, q.before).await?))
}

#[derive(Serialize, ToSchema)]
pub struct AuditCatalogue {
    version: u32,
    events: &'static [services::audit_events::EventType],
}

/// Every event the audit log can hold, with its fields.
#[utoipa::path(get, path = "/api/v1/admin/audit/catalogue", responses((status = 200, body = AuditCatalogue)), tag = "admin")]
pub async fn audit_catalogue(Admin(..): Admin) -> Json<AuditCatalogue> {
    Json(AuditCatalogue { version: services::audit_events::VERSION, events: services::audit_events::EVENTS })
}

/// Someone's other email addresses.
#[utoipa::path(get, path = "/api/v1/admin/users/{id}/emails", responses((status = 200, body = [forgust_db::user_emails::UserEmail])), tag = "admin")]
pub async fn list_user_emails(
    State(state): State<AppState>,
    Admin(..): Admin,
    Path(id): Path<i64>,
) -> ApiResult<Json<Vec<forgust_db::user_emails::UserEmail>>> {
    let u = person(&state, id).await?;
    Ok(Json(forgust_db::user_emails::list(&state.db, u.id).await?))
}

/// Confirm one of someone's addresses without a link: the administrator
/// vouches that it is theirs (an instance without email has no other way).
#[utoipa::path(post, path = "/api/v1/admin/users/{id}/emails/{email_id}/confirm", responses((status = 200, body = forgust_db::user_emails::UserEmail)), tag = "admin")]
pub async fn confirm_user_email(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Path((id, email_id)): Path<(i64, i64)>,
) -> ApiResult<Json<forgust_db::user_emails::UserEmail>> {
    let u = person(&state, id).await?;
    Ok(Json(services::emails::confirm_by_admin(&state, &p, &u, email_id).await?))
}

/// Remove one of someone's addresses (one they should not hold, or that
/// holds back its owner: a confirmed one is nobody else's).
#[utoipa::path(delete, path = "/api/v1/admin/users/{id}/emails/{email_id}", responses((status = 200)), tag = "admin")]
pub async fn remove_user_email(
    State(state): State<AppState>,
    Admin(_, p): Admin,
    Path((id, email_id)): Path<(i64, i64)>,
) -> ApiResult<Json<serde_json::Value>> {
    let u = person(&state, id).await?;
    services::emails::remove(&state, &p, &u, email_id).await?;
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_scheduled_task_can_be_run() {
        for task in crate::jobs::scheduled() {
            assert!(super::RUNNABLE.iter().any(|(t, _)| *t == task), "{task} is not in RUNNABLE");
        }
    }
}
