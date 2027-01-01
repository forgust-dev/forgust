//! Background jobs behind our own `JobQueue` trait (ADR-0004).
//!
//! Enqueueing happens inside the caller's transaction through graphile_worker's SQL
//! API (`graphile_worker.add_job`), so a job exists if and only if the write that
//! caused it committed. The worker side uses the graphile_worker crate.

use async_trait::async_trait;
use graphile_worker::{IntoTaskHandlerResult, TaskHandler, WorkerContext, WorkerOptions};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use forgust_storage::{is_zero_oid, null_as};

use crate::events::Event;
use crate::state::AppState;

/// Tasks without arguments accept whatever payload they are queued with:
/// the queue stores "none" as `{}`, cron adds `{"_cron": ...}`, and a unit
/// struct's own `Deserialize` only takes `null` (its jobs then failed on
/// "invalid type: map, expected unit struct").
macro_rules! payload_free {
    ($name:ident) => {
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                serde::de::IgnoredAny::deserialize(d)?;
                Ok($name)
            }
        }
    };
}
pub(crate) use payload_free;

/// A task whose payload is `{ report }` (missing: true), queued once at a
/// time (it replaces one still waiting) and not retried.
macro_rules! reported {
    ($name:ident) => {
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let payload = serde_json::Value::deserialize(d)?;
                Ok($name { report: payload.get("report").and_then(|r| r.as_bool()).unwrap_or(true) })
            }
        }

        impl $name {
            pub fn request(self) -> JobRequest {
                JobRequest {
                    task: Self::IDENTIFIER,
                    payload: serde_json::to_value(&self).unwrap_or_default(),
                    job_key: Some(Self::IDENTIFIER.into()),
                    max_attempts: Some(1),
                    ..Default::default()
                }
            }
        }
    };
}

pub const SCHEMA: &str = "graphile_worker";

/// What runs on its own, and when. Each task must read the payload its line
/// gives (none is `null`): `scheduled_tasks_read_their_payload` checks it.
const CRONTAB: &str = "*/5 * * * * cleanup\n17 * * * * maintenance_sweep\n* * * * * ci_sweep\n* * * * * job_leases\n43 */6 * * * update_check {report:false}\n29 */6 * * * mirror_vulnerability_dbs {report:false}\n*/5 * * * * mirror_sweep\n*/15 * * * * refresh_project_metrics {}";

/// The tasks that run on their own.
#[cfg(test)]
pub(crate) fn scheduled() -> impl Iterator<Item = &'static str> {
    CRONTAB.lines().filter_map(|l| l.split_whitespace().nth(5))
}

/// When `task` runs on its own, as a cron line; None when nothing schedules it.
pub(crate) fn schedule_of(task: &str) -> Option<String> {
    CRONTAB.lines().find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.get(5) == Some(&task)).then(|| f[..5].join(" "))
    })
}

#[derive(Debug, Clone, Default)]
pub struct JobRequest {
    pub task: &'static str,
    pub payload: serde_json::Value,
    /// Jobs in the same named queue run one at a time (per-repo serial work).
    pub queue: Option<String>,
    /// Deduplicates pending jobs with the same key.
    pub job_key: Option<String>,
    pub max_attempts: Option<i32>,
}

#[async_trait]
pub trait JobQueue: Send + Sync + 'static {
    /// Enqueue inside the caller's transaction.
    async fn enqueue(&self, conn: &mut PgConnection, job: JobRequest) -> anyhow::Result<()>;
}

pub struct GraphileQueue;

#[async_trait]
impl JobQueue for GraphileQueue {
    async fn enqueue(&self, conn: &mut PgConnection, job: JobRequest) -> anyhow::Result<()> {
        // Runtime-checked: the graphile_worker schema is created by the worker at
        // startup, so it is not visible to compile-time query checks.
        sqlx::query(
            "SELECT graphile_worker.add_job($1, $2::json, queue_name => $3, job_key => $4,
                     max_attempts => coalesce($5, 25), job_key_mode => 'replace')",
        )
        .bind(job.task)
        .bind(&job.payload)
        .bind(job.queue)
        .bind(job.job_key)
        .bind(job.max_attempts)
        .execute(conn)
        .await?;
        Ok(())
    }
}

pub fn repo_queue(project_id: i64) -> String {
    format!("repo:{project_id}")
}

// ------------------------------------------------------------------ tasks

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefUpdate {
    pub old: String,
    pub new: String,
    pub name: String,
}

impl RefUpdate {
    /// The ref did not exist before (its old id is null).
    pub fn is_create(&self) -> bool {
        is_zero_oid(&self.old)
    }

    /// The ref is gone (its new id is null).
    pub fn is_delete(&self) -> bool {
        is_zero_oid(&self.new)
    }
}

/// Follow-up work after a push (enqueued by the post-receive hook).
#[derive(Debug, Serialize, Deserialize)]
pub struct PostReceive {
    pub project_id: i64,
    pub updates: Vec<RefUpdate>,
    /// Who pushed (`kind:id`, see `Principal::encode`); pipelines run as them.
    #[serde(default)]
    pub principal: Option<String>,
    /// A pull mirror brought the changes: `principal` runs its pipelines but
    /// did not push them (no push events or webhook author for them).
    #[serde(default)]
    pub from_mirror: bool,
    /// Its push events are kept already ([`Self::kept`]).
    #[serde(default)]
    pub kept: bool,
}

/// Where a pushed ref's new commits start: its old commit, or for a new ref
/// the default branch's head (none when it is the default branch).
async fn push_base(state: &AppState, p: &forgust_db::projects::Project, u: &RefUpdate) -> Option<String> {
    if !u.is_create() {
        return Some(u.old.clone());
    }
    match p.default_branch.as_deref().map(|b| format!("refs/heads/{b}")).filter(|r| *r != u.name) {
        Some(r) => state.storage.resolve(p.id, &r).await.ok().flatten(),
        None => None,
    }
}

/// The commits a push brought to a ref (GitLab's push hook: the newest 20, and
/// how many in all), from `from` ([`push_base`]).
async fn push_commits(
    state: &AppState,
    p: &forgust_db::projects::Project,
    u: &RefUpdate,
    from: Option<&str>,
) -> (Vec<serde_json::Value>, usize) {
    if u.is_delete() || u.name.starts_with("refs/tags/") {
        return (Vec::new(), 0);
    }
    let list = match from {
        Some(f) => state.storage.log_between(p.id, f, &u.new, 20).await,
        None => state.storage.log(p.id, &u.new, None, 0, 20).await,
    };
    let Ok(list) = list else { return (Vec::new(), 0) };
    let total = match from {
        Some(f) if list.len() == 20 => state.storage.rev_list(p.id, f, &u.new, false).await.map(|v| v.len()).unwrap_or(list.len()),
        None if list.len() == 20 => state.storage.commit_count(p.id, &u.new).await.map(|n| n as usize).unwrap_or(list.len()),
        _ => list.len(),
    };
    let base = state.cfg.web_url(&p.full_path);
    let commits = list
        .iter()
        .map(|c| {
            let message = if c.body.is_empty() { c.subject.clone() } else { format!("{}\n\n{}", c.subject, c.body) };
            serde_json::json!({
                "id": c.id, "message": message, "title": c.subject, "url": format!("{base}/-/commit/{}", c.id),
                "author": { "name": c.author.name, "email": c.author.email },
            })
        })
        .collect();
    (commits, total)
}

/// A created or deleted ref's null id in the repository's own format (64 zeros
/// in SHA-256): Forgust's own changes write `ZERO_OID`, git's hooks the
/// repository's. Everything downstream (webhooks, pipelines) says it as git does.
fn own_null_ids(mut updates: Vec<RefUpdate>) -> Vec<RefUpdate> {
    for u in &mut updates {
        let (old, new) = (null_as(&u.old, &u.new).to_string(), null_as(&u.new, &u.old).to_string());
        (u.old, u.new) = (old, new);
    }
    updates
}

impl PostReceive {
    /// Someone pushed (git, or a change made here): pipelines run as them.
    pub fn pushed(project_id: i64, updates: Vec<RefUpdate>, principal: String) -> PostReceive {
        PostReceive { project_id, updates: own_null_ids(updates), principal: Some(principal), from_mirror: false, kept: false }
    }

    /// Whoever made the change had it kept as theirs with it (a branch created here, which shows among
    /// theirs at once): the job does not keep it again.
    pub fn kept(self) -> PostReceive {
        PostReceive { kept: true, ..self }
    }

    /// A pull mirror brought the changes; pipelines run as `runs_as`, if anyone.
    pub fn mirrored(project_id: i64, updates: Vec<RefUpdate>, runs_as: Option<String>) -> PostReceive {
        PostReceive { project_id, updates: own_null_ids(updates), principal: runs_as, from_mirror: true, kept: false }
    }

    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            // one at a time per repo, in push order (MR versions follow the
            // branch); not the maintenance queue, so pushes never wait on a repack
            queue: Some(format!("push:{}", self.project_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            job_key: None,
            max_attempts: Some(5),
        }
    }
}

impl PostReceive {
    /// Pipelines, push webhooks and maintenance accounting: never repeated.
    async fn once(&self, state: &AppState, pusher: Option<&crate::auth::Principal>) -> anyhow::Result<()> {
        if let Err(e) = crate::ci::on_push(state, self.project_id, &self.updates, pusher).await {
            tracing::warn!(project_id = self.project_id, error = %e, "CI on push failed");
        }
        if let Some(p) = forgust_db::projects::find(&state.db, self.project_id).await? {
            let deleted_tags: Vec<String> = self
                .updates
                .iter()
                .filter(|u| u.is_delete())
                .filter_map(|u| u.name.strip_prefix("refs/tags/").map(str::to_string))
                .collect();
            if !deleted_tags.is_empty()
                && let Err(e) = crate::services::releases::on_tags_deleted(state, &p, &deleted_tags).await
            {
                tracing::warn!(project_id = self.project_id, error = %e, "releases of deleted tags not deleted");
            }
            if !deleted_tags.is_empty() {
                crate::services::sbom::on_tags_deleted(state, &p, &deleted_tags).await;
            }
            // tags new (by a push, in the browser, by a release) or moved: their SBOMs
            let pushed_tags: Vec<(String, String)> = self
                .updates
                .iter()
                .filter(|u| !u.is_delete())
                .filter_map(|u| u.name.strip_prefix("refs/tags/").map(|t| (t.to_string(), u.new.clone())))
                .collect();
            crate::services::sbom::on_tags_pushed(state, &p, &pushed_tags).await;
            let author = pusher.filter(|_| !self.from_mirror);
            let who = author.and_then(|p| p.user());
            // the contributions calendar: a push event per branch or tag a person pushed
            let person = author.and_then(|p| p.direct_user());
            for u in &self.updates {
                let from = if u.is_delete() { None } else { push_base(state, &p, u).await };
                let (commits, total) = push_commits(state, &p, u, from.as_deref()).await;
                if let Some(user) = person
                    && !self.kept
                    && !u.is_delete()
                    && (u.name.starts_with("refs/heads/") || u.name.starts_with("refs/tags/"))
                {
                    // a branch's count is the hook's; a tag's is walked here
                    let n = match (&from, u.name.starts_with("refs/heads/")) {
                        (Some(_), true) => total,
                        (Some(f), false) => state.storage.rev_list(p.id, f, &u.new, false).await.map(|v| v.len()).unwrap_or(1),
                        (None, _) => 1,
                    };
                    if let Err(e) = forgust_db::contributions::record_push(&state.db, user.id, p.id, &u.name, n.min(100_000) as i32).await {
                        tracing::warn!(project_id = p.id, error = %e, "push event not recorded");
                    }
                }
                let payload = serde_json::json!({
                    "object_kind": "push", "event_name": "push", "ref": u.name,
                    "before": u.old, "after": u.new,
                    "checkout_sha": (!u.is_delete()).then_some(&u.new),
                    "user_id": who.map(|w| w.id), "user_username": who.map(|w| &w.username), "user_name": who.map(|w| &w.name),
                    "project": crate::services::mr::project_json(state, &p),
                    "commits": commits, "total_commits_count": total,
                });
                crate::services::webhooks::emit(state, &p, "push", payload).await;
            }
            if let Some(user) = person {
                state.events.publish(Event::Pushed { user_id: user.id, project_id: p.id });
            }
            // code search follows the default branch (on a first push it was
            // just set, in `after_push`)
            if let Some(default) = &p.default_branch
                && self.updates.iter().any(|u| u.name.strip_prefix("refs/heads/") == Some(default.as_str()))
            {
                crate::code_search::indexer::queue(state, self.project_id).await;
                // a public project's Install card reads the default branch
                if p.visibility == forgust_db::visibility::PUBLIC {
                    crate::services::install::queue_read(state, p.id).await;
                }
            }
            // contributors count the default branch's commits; a tag can bring a release its merge requests
            if self.updates.iter().any(|u| {
                u.name.starts_with("refs/tags/")
                    || p.default_branch.as_deref().is_some_and(|d| u.name.strip_prefix("refs/heads/") == Some(d))
            }) {
                crate::services::contributors::queue(state, self.project_id).await;
            }
        }
        // push mirrors follow (a pull mirror's updates come through here too)
        if let Err(e) = crate::services::repo_mirrors::after_push(state, self.project_id, &self.updates).await {
            tracing::warn!(project_id = self.project_id, error = %e, "push mirrors not queued");
        }
        refresh_repository_size(state, self.project_id).await;
        let pushes = forgust_db::maintenance::record_push(&state.db, self.project_id).await?;
        if pushes >= PUSHES_PER_MAINTENANCE {
            let mut conn = state.db.acquire().await?;
            state.jobs.enqueue(&mut conn, Maintenance { project_id: self.project_id, full: false }.request()).await?;
        }
        Ok(())
    }
}

/// Measure a repository on disk for the instance's storage view. Best effort.
pub async fn refresh_repository_size(state: &AppState, project_id: i64) {
    match state.storage.disk_size(project_id).await {
        Ok(bytes) => {
            if let Err(e) = forgust_db::admin::set_repository_bytes(&state.db, project_id, bytes as i64).await {
                tracing::warn!(project_id, error = %e, "repository size not recorded");
            }
        }
        Err(e) => tracing::debug!(project_id, error = %e, "repository not measured"),
    }
}

/// Pushes before a repo gets an incremental repack.
const PUSHES_PER_MAINTENANCE: i32 = 20;

impl TaskHandler for PostReceive {
    const IDENTIFIER: &'static str = "post_receive";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        // Only steps that are safe to repeat may fail the job (and retry it);
        // what follows them happens once, so it logs instead.
        crate::services::repos::after_push(state, self.project_id, &self.updates).await.map_err(|e| e.to_string())?;
        let pusher = match &self.principal {
            Some(p) => crate::hooks::decode_principal(state, p).await.ok(),
            None => None,
        };
        let by = pusher.as_ref().filter(|_| !self.from_mirror).and_then(|p| p.user()).map(|u| u.id);
        crate::services::mr::on_push(state, self.project_id, &self.updates, by).await.map_err(|e| e.to_string())?;
        // merge trains follow their targets and sources
        if let Err(e) = crate::services::merge_train::on_push(state, self.project_id).await {
            tracing::warn!(project_id = self.project_id, error = %e, "merge trains not refreshed");
        }
        if let Err(e) = self.once(state, pusher.as_ref()).await {
            tracing::warn!(project_id = self.project_id, error = %e, "post-receive follow-up failed");
        }
        Ok::<(), String>(())
    }
}

/// `git maintenance` work, serialized per repo (ADR-0004).
#[derive(Debug, Serialize, Deserialize)]
pub struct Maintenance {
    pub project_id: i64,
    pub full: bool,
}

impl Maintenance {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("maintenance:{}", self.project_id)),
            queue: Some(repo_queue(self.project_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for Maintenance {
    const IDENTIFIER: &'static str = "repo_maintenance";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        // exclusive: waits for in-flight pushes, blocks new ones meanwhile
        let lock = state.repo_locks.get(self.project_id);
        let _guard = lock.write().await;
        let started = std::time::Instant::now();
        state.storage.maintenance(self.project_id, self.full).await.map_err(|e| e.to_string())?;
        forgust_db::maintenance::record_maintenance(&state.db, self.project_id).await.map_err(|e| e.to_string())?;
        state.events.publish(Event::Push { project_id: self.project_id, refs: vec![] });
        metrics::histogram!("forgust_repo_maintenance_seconds").record(started.elapsed().as_secs_f64());
        Ok::<(), String>(())
    }
}

/// Bring the code search index up to date for one project (or remove a
/// deleted project from it). All of them share one queue: the index has a
/// single writer.
#[derive(Debug, Serialize, Deserialize)]
pub struct IndexCode {
    pub project_id: i64,
}

impl IndexCode {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            // pushes while one waits collapse into it: it reads the head when it runs
            job_key: Some(format!("code-index:{}", self.project_id)),
            queue: Some("code-index".into()),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            max_attempts: Some(5),
        }
    }
}

impl TaskHandler for IndexCode {
    const IDENTIFIER: &'static str = "index_code";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        let started = std::time::Instant::now();
        crate::code_search::indexer::index_project(state, self.project_id).await.map_err(|e| e.to_string())?;
        metrics::histogram!("forgust_code_index_seconds").record(started.elapsed().as_secs_f64());
        Ok::<(), String>(())
    }
}

/// Throw away what the code search index knows and index every project again
/// (Admin > Background jobs).
#[derive(Debug, Serialize, Default)]
pub struct ReindexCode;
payload_free!(ReindexCode);

impl TaskHandler for ReindexCode {
    const IDENTIFIER: &'static str = "reindex_code";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        let queued = crate::code_search::indexer::reindex_all(state).await.map_err(|e| e.to_string())?;
        tracing::info!(projects = queued, "code search: reindexing");
        Ok::<(), String>(())
    }
}

/// Hourly: full maintenance for repos pushed to since their last run.
#[derive(Debug, Serialize, Default)]
pub struct MaintenanceSweep;
payload_free!(MaintenanceSweep);

impl TaskHandler for MaintenanceSweep {
    const IDENTIFIER: &'static str = "maintenance_sweep";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        let due = forgust_db::maintenance::due(&state.db, 500).await.map_err(|e| e.to_string())?;
        let mut tx = state.db.begin().await.map_err(|e| e.to_string())?;
        // sizes for the admin storage view: unknown or a day old (a repack changes them)
        state.jobs.enqueue(&mut tx, MeasureRepositories.request()).await.map_err(|e| e.to_string())?;
        for project_id in due {
            state.jobs.enqueue(&mut tx, Maintenance { project_id, full: true }.request()).await.map_err(|e| e.to_string())?;
        }
        tx.commit().await.map_err(|e| e.to_string())?;
        // LFS objects no project uses any more go a day after they were last used
        if let Err(e) = crate::lfs::sweep_unused(state, crate::lfs::UNUSED_KEPT).await {
            tracing::warn!(error = %e, "unused LFS objects not swept");
        }
        // code search: projects the index is behind on (imports, restores, a
        // rebuilt index, deleted projects)
        if let Err(e) = crate::code_search::indexer::queue_due(state).await {
            tracing::warn!(error = %e, "code index jobs not queued");
        }
        Ok::<(), String>(())
    }
}

/// A backup asked for in Admin > Backups: the database and every repository,
/// into `<data_dir>/backups` (the blob store is backed up with its own tools).
#[derive(Debug, Serialize, Default)]
pub struct Backup;
payload_free!(Backup);

impl Backup {
    pub fn request(self) -> JobRequest {
        JobRequest { task: Self::IDENTIFIER, job_key: Some("backup".into()), max_attempts: Some(1), ..Default::default() }
    }
}

impl TaskHandler for Backup {
    const IDENTIFIER: &'static str = "backup";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        let dir = crate::backup::backup(&state.cfg, state.storage.as_ref(), &state.db, &state.cfg.backups_dir())
            .await
            .map_err(|e| forgust_db::admin::redact_error(&e.to_string()))?;
        tracing::info!(dir = %dir.display(), "backup written");
        Ok::<(), String>(())
    }
}

/// Measure the repositories whose size is unknown or a day old (Admin > Storage).
#[derive(Debug, Serialize, Default)]
pub struct MeasureRepositories;
payload_free!(MeasureRepositories);

impl MeasureRepositories {
    pub fn request(self) -> JobRequest {
        JobRequest { task: Self::IDENTIFIER, job_key: Some("measure_repositories".into()), max_attempts: Some(3), ..Default::default() }
    }
}

impl TaskHandler for MeasureRepositories {
    const IDENTIFIER: &'static str = "measure_repositories";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        for project_id in forgust_db::admin::stale_repository_sizes(&state.db, 1000).await.map_err(|e| e.to_string())? {
            refresh_repository_size(state, project_id).await;
        }
        // then how full each quota is: banners, and an email when one fills up
        crate::services::quotas::measure(state).await.map_err(|e| format!("{e:#}"))?;
        Ok::<(), String>(())
    }
}

/// An administrator asked what the blob store holds (Admin > Storage): list it
/// once, by top-level prefix, with what nothing references, within limits.
#[derive(Debug, Serialize, Default)]
pub struct ScanBlobs;
payload_free!(ScanBlobs);

impl ScanBlobs {
    pub fn request(self) -> JobRequest {
        JobRequest { task: Self::IDENTIFIER, job_key: Some("blob_scan".into()), max_attempts: Some(1), ..Default::default() }
    }
}

/// At most this many objects per scan, for at most this long.
const BLOB_SCAN_MAX_OBJECTS: u64 = 5_000_000;
const BLOB_SCAN_BUDGET: std::time::Duration = std::time::Duration::from_secs(15 * 60);

impl TaskHandler for ScanBlobs {
    const IDENTIFIER: &'static str = "blob_scan";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        let limits = crate::services::blob_scan::Limits {
            max_objects: BLOB_SCAN_MAX_OBJECTS,
            budget: BLOB_SCAN_BUDGET,
            min_age: chrono::Duration::days(1),
        };
        let (r, error) = match crate::services::blob_scan::scan(state, &limits).await {
            Ok(r) => (r, None),
            Err(e) => (
                crate::services::blob_scan::Report { prefixes: Vec::new(), orphans: Vec::new(), complete: false },
                Some(forgust_db::admin::redact_error(&format!("{e:#}"))),
            ),
        };
        forgust_db::admin::finish_blob_scan(&state.db, &r.prefixes, &r.orphans, r.complete, error.as_deref())
            .await
            .map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Every few minutes: expired sessions, tokens and memberships, old webhook
/// deliveries, idle git processes.
#[derive(Debug, Serialize, Default)]
pub struct Cleanup;
payload_free!(Cleanup);

impl TaskHandler for Cleanup {
    const IDENTIFIER: &'static str = "cleanup";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        forgust_db::sessions::delete_expired(&state.db).await.map_err(|e| e.to_string())?;
        forgust_db::oauth::forget_unused(&state.db).await.map_err(|e| e.to_string())?;
        // memberships and shares that expired: their access ends now
        let mut conn = state.db.acquire().await.map_err(|e| e.to_string())?;
        let ended = forgust_db::members::expire(&mut conn).await.map_err(|e| e.to_string())?;
        if !ended.is_empty() {
            tracing::info!(users = ended.len(), "expired memberships removed");
        }
        // tried again by the next run; the rest goes on
        if let Err(e) = crate::services::machine_access::warn_expiring(state).await {
            tracing::warn!(error = %e, "expiring machine access not told");
        }
        // notifications read a month ago leave the inbox
        forgust_db::notifications::prune(&state.db, 30).await.map_err(|e| e.to_string())?;
        // what AI assistants did a week ago, for tokens that have called nothing since
        forgust_db::mcp::prune_calls(&state.db).await.map_err(|e| e.to_string())?;
        // what registries answered about names no Install card has any more
        forgust_db::install::forget_answers(&state.db).await.map_err(|e| e.to_string())?;
        // webhook deliveries past the ones their hook's page lists
        let pruned = crate::services::webhooks::prune_deliveries(state).await.map_err(|e| e.to_string())?;
        if pruned > 0 {
            tracing::debug!(deliveries = pruned, "old webhook deliveries deleted");
        }
        state.storage.reap_idle();
        metrics::gauge!("forgust_catfile_processes").set(state.storage.catfile_processes() as f64);
        Ok::<(), String>(())
    }
}

/// Deliver one webhook; retries with graphile_worker's backoff.
#[derive(Debug, Serialize, Deserialize)]
pub struct DeliverWebhook {
    pub delivery_id: i64,
}

impl DeliverWebhook {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: None,
            job_key: None,
            max_attempts: Some(crate::services::webhooks::MAX_ATTEMPTS),
        }
    }
}

impl TaskHandler for DeliverWebhook {
    const IDENTIFIER: &'static str = "deliver_webhook";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::webhooks::deliver(state, self.delivery_id).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Read a finished job's JUnit report (M7).
#[derive(Debug, Serialize, Deserialize)]
pub struct ParseTestReport {
    pub build_id: i64,
}

impl ParseTestReport {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("test-report:{}", self.build_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: None,
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for ParseTestReport {
    const IDENTIFIER: &'static str = "parse_test_report";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::ci::reports::store_test_report(state, self.build_id).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Read a finished job's coverage report (Cobertura or JaCoCo).
#[derive(Debug, Serialize, Deserialize)]
pub struct ReadCoverageReport {
    pub build_id: i64,
}

impl ReadCoverageReport {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("coverage-report:{}", self.build_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: None,
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for ReadCoverageReport {
    const IDENTIFIER: &'static str = "read_coverage_report";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::ci::coverage::store(state, self.build_id).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Read a finished job's SCIP index (code navigation).
#[derive(Debug, Serialize, Deserialize)]
pub struct ReadScipIndex {
    pub build_id: i64,
}

impl ReadScipIndex {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("scip-index:{}", self.build_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: None,
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for ReadScipIndex {
    const IDENTIFIER: &'static str = "read_scip_index";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::code_nav::scip::store(state, self.build_id).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Count a project's new commits for its contributors (Analytics), and link
/// merged merge requests to the releases that have them.
#[derive(Debug, Serialize, Deserialize)]
pub struct RefreshContributors {
    pub project_id: i64,
}

impl RefreshContributors {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("contributors:{}", self.project_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            // one count at a time: a second one would add the same commits again
            queue: Some(repo_queue(self.project_id)),
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for RefreshContributors {
    const IDENTIFIER: &'static str = "refresh_contributors";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::contributors::refresh(state, self.project_id).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Read the commands of a public project's Install card from its default branch, when it
/// moved; then ask the registries about their names, if they have not answered for a day.
#[derive(Debug, Serialize, Deserialize)]
pub struct RefreshInstall {
    pub project_id: i64,
}

impl RefreshInstall {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("install:{}", self.project_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            // one read at a time on the instance: each holds a repository's manifests
            queue: Some("install".into()),
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for RefreshInstall {
    const IDENTIFIER: &'static str = "refresh_install";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::install::refresh(state, self.project_id).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Ask the package registries about the names of a public project's Install card. One ask
/// at a time on the instance, at most one request a second to each registry.
#[derive(Debug, Serialize, Deserialize)]
pub struct AskRegistries {
    pub project_id: i64,
}

impl AskRegistries {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("install-ask:{}", self.project_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: Some("registries".into()),
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for AskRegistries {
    const IDENTIFIER: &'static str = "ask_registries";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::install::ask(state, self.project_id).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Work out the analytics that projects export to `/metrics`: of one project
/// (just turned on), or of all of them (every 15 minutes).
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct RefreshProjectMetrics {
    #[serde(default)]
    pub project_id: Option<i64>,
}

impl RefreshProjectMetrics {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(match self.project_id {
                Some(id) => format!("project-metrics:{id}"),
                None => "project-metrics".into(),
            }),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: None,
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for RefreshProjectMetrics {
    const IDENTIFIER: &'static str = "refresh_project_metrics";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::project_metrics::refresh(state, self.project_id).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Read a finished job's security reports: one project at a time,
/// in order, before its pipeline's resolution.
#[derive(Debug, Serialize, Deserialize)]
pub struct ReadSecurityReports {
    pub build_id: i64,
    pub project_id: i64,
}

impl ReadSecurityReports {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("security-read:{}", self.build_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: Some(format!("security:{}", self.project_id)),
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for ReadSecurityReports {
    const IDENTIFIER: &'static str = "read_security_reports";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::security::ingest(state, self.build_id).await.map_err(|e| format!("{e:#}"))?;
        Ok::<(), String>(())
    }
}

/// A review job ended: check its report and post what holds up.
#[derive(Debug, Serialize, Deserialize)]
pub struct ReadAiReview {
    pub build_id: i64,
}

impl ReadAiReview {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("ai-review-read:{}", self.build_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: None,
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for ReadAiReview {
    const IDENTIFIER: &'static str = "read_ai_review";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::ai_review::ingest(state, self.build_id).await.map_err(|e| format!("{e:#}"))?;
        Ok::<(), String>(())
    }
}

/// Start the AI runs a project has done by themselves. One at a time: they
/// share the instance's places.
#[derive(Debug, Serialize, Deserialize)]
pub struct StartAiReviews {}

impl StartAiReviews {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(Self::IDENTIFIER.into()),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: Some(Self::IDENTIFIER.into()),
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for StartAiReviews {
    const IDENTIFIER: &'static str = "start_ai_reviews";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::ai_review::start_queued(state).await.map_err(|e| format!("{e:#}"))?;
        Ok::<(), String>(())
    }
}

/// Map a commit for the Smart View (`map` is its row of `smart_view_maps`). One at a time on
/// the instance: each takes a process of its own, its CPU and its memory.
#[derive(Debug, Serialize, Deserialize)]
pub struct MapCommit {
    pub map: i64,
}

impl MapCommit {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("smart-view-map:{}", self.map)),
            queue: Some("smart-view".into()),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            // once more when the server stopped under it (given back by the worker recovery); a
            // map that failed is the map's state
            max_attempts: Some(2),
        }
    }
}

impl TaskHandler for MapCommit {
    const IDENTIFIER: &'static str = "map_commit";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        let started = std::time::Instant::now();
        crate::services::smart_view::map_commit(state, self.map).await.map_err(|e| format!("{e:#}"))?;
        metrics::histogram!("forgust_smart_view_map_seconds").record(started.elapsed().as_secs_f64());
        Ok::<(), String>(())
    }
}

/// A pipeline ended: resolve what its complete default-branch scans no longer find.
#[derive(Debug, Serialize, Deserialize)]
pub struct ResolveSecurityFindings {
    pub pipeline_id: i64,
    pub project_id: i64,
}

impl ResolveSecurityFindings {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("security-resolve:{}", self.pipeline_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: Some(format!("security:{}", self.project_id)),
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for ResolveSecurityFindings {
    const IDENTIFIER: &'static str = "resolve_security_findings";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::security::resolve(state, self.pipeline_id).await.map_err(|e| format!("{e:#}"))?;
        Ok::<(), String>(())
    }
}

/// A merge train follows a pipeline that ended: its car merges or leaves
/// ([`crate::services::merge_train::pipeline_changed`]). Not inside the
/// pipeline's own processing: leaving rebuilds the train under its lock,
/// which a pipeline canceled while the train is rebuilt would wait for.
#[derive(Debug, Serialize, Deserialize)]
pub struct MergeTrainPipeline {
    pub pipeline_id: i64,
    pub project_id: i64,
    pub status: String,
}

impl MergeTrainPipeline {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("merge-train:{}", self.pipeline_id)),
            queue: Some(format!("merge-train:{}", self.project_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            max_attempts: Some(3),
        }
    }
}

impl TaskHandler for MergeTrainPipeline {
    const IDENTIFIER: &'static str = "merge_train_pipeline";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::merge_train::pipeline_changed(state, self.project_id, self.pipeline_id, &self.status)
            .await
            .map_err(|e| format!("{e:#}"))?;
        Ok::<(), String>(())
    }
}

/// A pipeline ended that other workflows wait for (`on: workflow`): they
/// start. Tried for hours: until it's done, its merge request can't merge.
#[derive(Debug, Serialize, Deserialize)]
pub struct WorkflowEnded {
    pub pipeline_id: i64,
    pub status: String,
}

impl WorkflowEnded {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            // each end counts, one at a time
            job_key: None,
            queue: Some(format!("workflow-ended:{}", self.pipeline_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            max_attempts: Some(12),
        }
    }
}

impl TaskHandler for WorkflowEnded {
    const IDENTIFIER: &'static str = "workflow_ended";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        let last = ctx.job().attempts() >= ctx.job().max_attempts();
        crate::ci::workflows::follow_up(state, self.pipeline_id, &self.status, last).await.map_err(|e| format!("{e:#}"))?;
        Ok::<(), String>(())
    }
}

/// A merge train that couldn't be rebuilt or merged for a reason of the
/// server's own (the database, the storage) is tried again, a few times over
/// some minutes ([`crate::services::merge_train::retry`]).
#[derive(Debug, Serialize, Deserialize)]
pub struct MergeTrainRetry {
    pub project_id: i64,
    pub target_branch: String,
}

impl MergeTrainRetry {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            job_key: Some(format!("merge-train-retry:{}:{}", self.project_id, self.target_branch)),
            queue: Some(format!("merge-train:{}", self.project_id)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            max_attempts: Some(6),
        }
    }
}

impl TaskHandler for MergeTrainRetry {
    const IDENTIFIER: &'static str = "merge_train_retry";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        let last = ctx.job().attempts() >= ctx.job().max_attempts();
        crate::services::merge_train::retry(state, self.project_id, &self.target_branch, last).await.map_err(|e| format!("{e:#}"))?;
        Ok::<(), String>(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SendEmail {
    pub email: crate::services::notify::Email,
}

impl SendEmail {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            payload: serde_json::to_value(&self).unwrap_or_default(),
            queue: None,
            job_key: None,
            max_attempts: Some(5),
        }
    }
}

impl TaskHandler for SendEmail {
    const IDENTIFIER: &'static str = "send_email";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        state.mailer.send(&self.email).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    }
}

/// Spike for M0: a no-op job used by tests to prove transactional enqueue.
#[derive(Debug, Serialize, Deserialize)]
pub struct Ping {
    pub marker: String,
}

impl TaskHandler for Ping {
    const IDENTIFIER: &'static str = "ping";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        if let Some(state) = ctx.get_ext::<AppState>() {
            state.events.publish(Event::RepoReset { project_id: -1 });
        }
        tracing::info!(marker = %self.marker, "ping job ran");
        Ok::<(), String>(())
    }
}

/// CI housekeeping: silent jobs, log archiving, expired artifacts (every minute).
#[derive(Debug, Serialize, Default)]
pub struct CiSweep;
payload_free!(CiSweep);

impl TaskHandler for CiSweep {
    const IDENTIFIER: &'static str = "ci_sweep";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::ci::sweep_unless_running(state).await.map_err(|e| e.to_string())?;
        crate::services::auto_merge::sweep(state).await.map_err(|e| e.to_string())
    }
}

/// Re-encrypt the stored secrets with a new data key (a rotation, ADR-0033).
#[derive(Debug, Serialize, Deserialize)]
pub struct ResealSecrets {
    pub version: i32,
}

impl ResealSecrets {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: Self::IDENTIFIER,
            payload: serde_json::to_value(&self).unwrap_or_default(),
            job_key: Some(Self::IDENTIFIER.into()),
            ..Default::default()
        }
    }
}

impl TaskHandler for ResealSecrets {
    const IDENTIFIER: &'static str = "reseal_secrets";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        crate::services::data_keys::reseal(state, self.version).await.map_err(|e| format!("{e:#}"))
    }
}

/// Ask GitHub for the latest Forgust release (every 6 hours, at start, when
/// turned on, or from Admin > Jobs; unless turned off).
#[derive(Debug, Serialize)]
pub struct UpdateCheck {
    /// Fail when the check does. Scheduled runs say `false`: an offline instance
    /// would fill the failed jobs, and the next run tries again. Admin > Jobs
    /// queues no payload, so an administrator's run shows why it failed.
    pub report: bool,
}

reported!(UpdateCheck);

impl TaskHandler for UpdateCheck {
    const IDENTIFIER: &'static str = "update_check";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        match crate::services::updates::check(state).await {
            Err(e) if self.report => Err(format!("release check failed: {e:#}")),
            Err(e) => {
                // with its causes: "error sending request" alone says nothing of DNS, TLS or a refused connection
                tracing::warn!(error = %format!("{e:#}"), "release check failed");
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }
}

/// Copy Trivy's databases into the mirror (every 6 hours, when mirroring is
/// turned on, or from Admin > Jobs; nothing while it is off).
#[derive(Debug, Serialize)]
pub struct MirrorVulnerabilityDbs {
    /// Fail when a copy does (as [`UpdateCheck`]: scheduled runs log it).
    pub report: bool,
}

reported!(MirrorVulnerabilityDbs);

impl TaskHandler for MirrorVulnerabilityDbs {
    const IDENTIFIER: &'static str = "mirror_vulnerability_dbs";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        // one copy at a time, whichever worker runs it: the lock ends with
        // its transaction, however the copy ends
        let mut lock = state.db.begin().await.map_err(|e| e.to_string())?;
        let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended('mirror_vulnerability_dbs', 0))")
            .fetch_one(&mut *lock)
            .await
            .map_err(|e| e.to_string())?;
        if !got {
            return Ok(());
        }
        let r = crate::services::vulnerability_dbs::sync(state).await;
        drop(lock);
        match r {
            Err(e) if self.report => Err(format!("{e:#}")),
            _ => Ok(()),
        }
    }
}

/// Start the worker (role `worker`). Also installs the graphile schema.
#[expect(deprecated)]
pub async fn start_worker(state: AppState, concurrency: usize) -> anyhow::Result<tokio::task::JoinHandle<()>> {
    let check_state = state.clone();
    let worker = WorkerOptions::default()
        .concurrency(concurrency)
        .schema(SCHEMA)
        // its jobs use the pool of the requests (`state.db`), the worker its own
        .pg_pool(crate::app::worker_pool(&state.db))
        .define_job::<PostReceive>()
        .define_job::<Maintenance>()
        .define_job::<MaintenanceSweep>()
        .define_job::<IndexCode>()
        .define_job::<ReindexCode>()
        .define_job::<Cleanup>()
        .define_job::<ScanBlobs>()
        .define_job::<MeasureRepositories>()
        .define_job::<ReadSecurityReports>()
        .define_job::<ReadAiReview>()
        .define_job::<StartAiReviews>()
        .define_job::<MapCommit>()
        .define_job::<ResolveSecurityFindings>()
        .define_job::<MergeTrainPipeline>()
        .define_job::<MergeTrainRetry>()
        .define_job::<WorkflowEnded>()
        .define_job::<Backup>()
        .define_job::<Ping>()
        .define_job::<ParseTestReport>()
        .define_job::<ReadCoverageReport>()
        .define_job::<ReadScipIndex>()
        .define_job::<RefreshContributors>()
        .define_job::<RefreshInstall>()
        .define_job::<AskRegistries>()
        .define_job::<RefreshProjectMetrics>()
        .define_job::<DeliverWebhook>()
        .define_job::<SendEmail>()
        .define_job::<CiSweep>()
        .define_job::<UpdateCheck>()
        .define_job::<ResealSecrets>()
        .define_job::<crate::ci::leases::JobLeases>()
        .define_job::<MirrorVulnerabilityDbs>()
        .define_job::<crate::services::sbom::StoreSbom>()
        .define_job::<crate::services::auto_merge::AutoMergeCheck>()
        .define_job::<crate::services::bot::backports::Backport>()
        .define_job::<crate::import::ImportJob>()
        .define_job::<crate::services::repo_mirrors::MirrorUpdate>()
        .define_job::<crate::services::repo_mirrors::MirrorSweep>()
        .with_crontab(CRONTAB)?
        .listen_os_shutdown_signals(false)
        // a worker that stops answering (a restart, a crash) gives its jobs back
        // within minutes: else they stay locked to it for hours, and so does
        // their queue (an import's projects run in one)
        .worker_recovery(graphile_worker::WorkerRecoveryConfig::default().enabled(true))
        .add_extension(state)
        .init()
        .await?;
    // code search: projects not indexed yet (an upgrade, a new or restored
    // index) start now rather than at the next hourly sweep
    // (not awaited: the listeners do not wait for it)
    let sweep_state = check_state.clone();
    tokio::spawn(async move {
        match crate::code_search::indexer::queue_due(&sweep_state).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(projects = n, "code search: indexing"),
            Err(e) => tracing::warn!(error = %e, "code index jobs not queued"),
        }
    });
    // a fresh install, or one that was down, hears of a release now rather than in up to 6 hours
    if let Err(e) = crate::services::updates::queue_check(&check_state).await {
        tracing::warn!(error = %e, "could not queue the release check");
    }
    Ok(tokio::spawn(async move {
        if let Err(e) = worker.run().await {
            tracing::error!(error = %e, "job worker stopped");
        }
    }))
}

/// Install the graphile_worker schema without running jobs (API-only processes).
pub async fn migrate(pool: &sqlx::PgPool) -> anyhow::Result<()> {
    let _ = WorkerOptions::default().schema(SCHEMA).pg_pool(pool.clone()).define_job::<Ping>().init().await?;
    Ok(())
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    #[test]
    fn tasks_without_arguments_take_any_payload() {
        for payload in [serde_json::Value::Null, serde_json::json!({}), serde_json::json!({ "_cron": { "ts": "x", "backfilled": false } })]
        {
            serde_json::from_value::<CiSweep>(payload.clone()).unwrap();
            serde_json::from_value::<Cleanup>(payload.clone()).unwrap();
            serde_json::from_value::<MaintenanceSweep>(payload.clone()).unwrap();
            serde_json::from_value::<MeasureRepositories>(payload.clone()).unwrap();
            serde_json::from_value::<ScanBlobs>(payload.clone()).unwrap();
            serde_json::from_value::<Backup>(payload).unwrap();
        }
    }

    /// A scheduled task that can't read its line's payload fails every run,
    /// and nothing else says so (the mirror sweep did, from 0.7.0 to 0.9.1).
    #[test]
    fn scheduled_tasks_read_their_payload() {
        fn reads<T: serde::de::DeserializeOwned>(payload: serde_json::Value) -> Result<(), String> {
            serde_json::from_value::<T>(payload).map(|_| ()).map_err(|e| e.to_string())
        }
        for line in graphile_worker::parse_crontab(CRONTAB).unwrap() {
            let mut cron = line.payload.clone().unwrap_or(serde_json::json!({}));
            cron["_cron"] = serde_json::json!({ "ts": "x", "backfilled": false });
            for payload in [line.payload.clone().unwrap_or(serde_json::Value::Null), cron] {
                let read = match line.task_identifier.as_str() {
                    Cleanup::IDENTIFIER => reads::<Cleanup>(payload),
                    MaintenanceSweep::IDENTIFIER => reads::<MaintenanceSweep>(payload),
                    CiSweep::IDENTIFIER => reads::<CiSweep>(payload),
                    crate::ci::leases::JobLeases::IDENTIFIER => reads::<crate::ci::leases::JobLeases>(payload),
                    UpdateCheck::IDENTIFIER => reads::<UpdateCheck>(payload),
                    MirrorVulnerabilityDbs::IDENTIFIER => reads::<MirrorVulnerabilityDbs>(payload),
                    crate::services::repo_mirrors::MirrorSweep::IDENTIFIER => reads::<crate::services::repo_mirrors::MirrorSweep>(payload),
                    RefreshProjectMetrics::IDENTIFIER => reads::<RefreshProjectMetrics>(payload),
                    other => panic!("`{other}` is scheduled: add its type here"),
                };
                assert!(read.is_ok(), "{}: {}", line.task_identifier, read.unwrap_err());
            }
        }
    }

    #[test]
    fn only_runs_asked_for_report_a_failed_release_check() {
        // Admin > Jobs queues null, which the queue stores as `{}`
        assert!(serde_json::from_value::<UpdateCheck>(serde_json::Value::Null).unwrap().report);
        assert!(serde_json::from_value::<UpdateCheck>(serde_json::json!({})).unwrap().report);
        // the crontab line and `queue_check` say so
        let cron = serde_json::json!({ "report": false, "_cron": { "ts": "x", "backfilled": false } });
        assert!(!serde_json::from_value::<UpdateCheck>(cron).unwrap().report);
        let queued = UpdateCheck { report: false }.request();
        assert_eq!(queued.payload, serde_json::json!({ "report": false }));
        assert!(!serde_json::from_value::<UpdateCheck>(queued.payload).unwrap().report);
    }
}
