//! CI: runners, pipelines, jobs, the pending queue and trace chunks (M4,
//! ADR-0014 and ADR-0017).

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, PgExecutor, Row};

use crate::Result;

/// A live log is stored as the runner sends it, one row per update, and an
/// update larger than this is split in rows of this size (ADR-0014).
pub const TRACE_CHUNK: i64 = 128 * 1024;

// ---------------------------------------------------------------- settings

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ProjectCiSettings {
    pub project_id: i64,
    pub instance_runners_enabled: bool,
    pub only_merge_if_pipeline_succeeds: bool,
    pub job_token_scope_enabled: bool,
    /// Cancel older pipelines of a branch when a new commit's pipeline starts.
    pub auto_cancel_redundant: bool,
    /// Merge requests merge through a merge train (each tested on the merge
    /// of everything ahead of it).
    pub merge_trains_enabled: bool,
    /// Merge check: no new critical or high security finding left
    /// undismissed.
    pub block_new_security_findings: bool,
}

impl ProjectCiSettings {
    /// What a project gets before anyone saves its CI/CD settings.
    pub fn defaults(project_id: i64) -> Self {
        ProjectCiSettings {
            project_id,
            instance_runners_enabled: true,
            only_merge_if_pipeline_succeeds: false,
            job_token_scope_enabled: true,
            auto_cancel_redundant: true,
            merge_trains_enabled: false,
            block_new_security_findings: false,
        }
    }
}

/// The project's CI/CD settings (defaults when never saved; reads write nothing).
pub async fn settings(e: impl PgExecutor<'_>, project_id: i64) -> Result<ProjectCiSettings> {
    Ok(sqlx::query_as!(
        ProjectCiSettings,
        "SELECT project_id, instance_runners_enabled, only_merge_if_pipeline_succeeds, job_token_scope_enabled, auto_cancel_redundant, merge_trains_enabled,
                block_new_security_findings
         FROM ci_project_settings WHERE project_id = $1",
        project_id
    )
    .fetch_optional(e)
    .await?
    .unwrap_or_else(|| ProjectCiSettings::defaults(project_id)))
}

pub async fn update_settings(e: impl PgExecutor<'_>, s: &ProjectCiSettings) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_project_settings (project_id, instance_runners_enabled, only_merge_if_pipeline_succeeds,
                                          job_token_scope_enabled, auto_cancel_redundant, merge_trains_enabled,
                                          block_new_security_findings)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (project_id) DO UPDATE SET instance_runners_enabled = $2, only_merge_if_pipeline_succeeds = $3,
             job_token_scope_enabled = $4, auto_cancel_redundant = $5, merge_trains_enabled = $6,
             block_new_security_findings = $7",
        s.project_id,
        s.instance_runners_enabled,
        s.only_merge_if_pipeline_succeeds,
        s.job_token_scope_enabled,
        s.auto_cancel_redundant,
        s.merge_trains_enabled,
        s.block_new_security_findings
    )
    .execute(e)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------- runners

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Runner {
    pub id: i64,
    /// `instance`, `group` or `project`.
    pub kind: String,
    pub group_id: Option<i64>,
    pub project_id: Option<i64>,
    pub description: String,
    /// Last four characters of the token, to tell tokens apart.
    pub token_last4: String,
    pub tags: Vec<String>,
    pub run_untagged: bool,
    pub protected_only: bool,
    pub paused: bool,
    pub maximum_timeout_secs: Option<i32>,
    /// Added to run its jobs on its machine itself, without Docker: those
    /// with no image, which ask for it by its tags.
    pub host: bool,
    pub created_at: DateTime<Utc>,
    pub contacted_at: Option<DateTime<Utc>>,
    /// A forgust-runner registered with the token (its key proves it on
    /// every connection); until then the token is waiting to be used.
    pub registered: bool,
}

/// An executor of a Forgust runner's machine and its slots, as it last said.
#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ExecutorSlots {
    /// `docker`, `micro_vm`, `kubernetes` or `host`.
    pub kind: String,
    pub slots_total: i64,
    pub slots_free: i64,
    /// The most each of its jobs may use; missing: a runner that doesn't say.
    pub limits: Option<JobLimits>,
}

#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct JobLimits {
    /// Thousandths of a CPU; missing: no limit.
    pub cpu_millis: Option<u64>,
    /// Missing: no limit.
    pub memory_bytes: Option<u64>,
}

/// A Forgust runner host's own caches, as its last heartbeat said.
#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct HostCache {
    pub bytes: u64,
    pub entries: u64,
    /// Past this, the least recently used go.
    pub max_bytes: u64,
    /// What they are made of; missing: a runner that doesn't say.
    pub parts: Option<HostCacheParts>,
    /// The projects' git mirrors, which have a limit of their own; missing
    /// when they're off, or not measured yet.
    pub mirrors: Option<HostMirrors>,
    /// The projects whose jobs' caches are the biggest, that one first (none
    /// for who can't manage the runner).
    #[serde(default)]
    #[schema(required = true)]
    pub projects: Vec<HostProjectCaches>,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct HostCacheParts {
    /// The caches jobs restore and save.
    pub jobs: HostCachePart,
    pub functions: HostCachePart,
    pub actions: HostCachePart,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct HostCachePart {
    pub bytes: u64,
    pub entries: u64,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct HostMirrors {
    pub bytes: u64,
    pub entries: u64,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct HostProjectCaches {
    pub project_id: i64,
    /// `group/project`, on the runner's own page; missing for a project that
    /// is gone, or that the viewer can't see.
    pub project_path: Option<String>,
    pub bytes: u64,
    pub entries: u64,
}

/// The machine a Forgust runner's jobs run on and how much of it is used, by
/// whatever runs there, as its last heartbeat said.
#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct MachineResources {
    pub cpus: u32,
    /// Of all its CPUs together, over the last seconds; missing until
    /// measured, or for a container engine on another machine.
    pub cpu_percent: Option<u8>,
    pub memory_bytes: u64,
    /// Missing for a container engine on another machine.
    pub memory_used_bytes: Option<u64>,
    /// The disks the runner and its jobs write to, each once.
    #[serde(default)]
    #[schema(required = true)]
    pub disks: Vec<MachineDisk>,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct MachineDisk {
    /// `jobs` (images, containers and volumes, or the jobs' directories), `caches`.
    pub holds: Vec<String>,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

pub struct NewRunner<'a> {
    pub kind: &'a str,
    pub group_id: Option<i64>,
    pub project_id: Option<i64>,
    pub description: &'a str,
    pub token_hash: &'a [u8],
    pub token_last4: &'a str,
    pub tags: &'a [String],
    pub run_untagged: bool,
    pub protected_only: bool,
    pub paused: bool,
    pub maximum_timeout_secs: Option<i32>,
    pub host: bool,
    pub created_by: Option<i64>,
}

pub async fn create_runner(e: impl PgExecutor<'_>, r: NewRunner<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO ci_runners (kind, group_id, project_id, description, token_hash, token_last4, tags, run_untagged,
                                 protected_only, maximum_timeout_secs, created_by, paused, host)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING id",
        r.kind,
        r.group_id,
        r.project_id,
        r.description,
        r.token_hash,
        r.token_last4,
        r.tags,
        r.run_untagged,
        r.protected_only,
        r.maximum_timeout_secs,
        r.created_by,
        r.paused,
        r.host
    )
    .fetch_one(e)
    .await
}

pub async fn runner(e: impl PgExecutor<'_>, id: i64) -> Result<Option<Runner>> {
    sqlx::query_as!(
        Runner,
        "SELECT id, kind, group_id, project_id, description, token_last4, tags, run_untagged, protected_only, paused,
                maximum_timeout_secs, host, created_at, contacted_at, public_key IS NOT NULL AS \"registered!\"
         FROM ci_runners WHERE id = $1",
        id
    )
    .fetch_optional(e)
    .await
}

/// Runners a project can use: its own, those of its ancestor groups, and
/// instance runners when enabled for the project.
pub async fn runners_for_project(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<Runner>> {
    sqlx::query_as!(
        Runner,
        "SELECT r.id, r.kind, r.group_id, r.project_id, r.description, r.token_last4, r.tags, r.run_untagged, r.protected_only,
                r.paused, r.maximum_timeout_secs, r.host, r.created_at, r.contacted_at, r.public_key IS NOT NULL AS \"registered!\"
         FROM ci_runners r, projects p JOIN namespaces n ON n.id = p.namespace_id
         LEFT JOIN ci_project_settings s ON s.project_id = p.id
         WHERE p.id = $1
           AND (r.project_id = p.id
                OR r.group_id = ANY (n.traversal_ids)
                OR (r.kind = 'instance' AND coalesce(s.instance_runners_enabled, true)))
         ORDER BY r.kind = 'project' DESC, r.kind = 'group' DESC, r.id",
        project_id
    )
    .fetch_all(e)
    .await
}

pub async fn runners_of_group(e: impl PgExecutor<'_>, group_id: i64) -> Result<Vec<Runner>> {
    sqlx::query_as!(
        Runner,
        "SELECT id, kind, group_id, project_id, description, token_last4, tags, run_untagged, protected_only, paused,
                maximum_timeout_secs, host, created_at, contacted_at, public_key IS NOT NULL AS \"registered!\"
         FROM ci_runners WHERE group_id = $1 ORDER BY id",
        group_id
    )
    .fetch_all(e)
    .await
}

pub async fn instance_runners(e: impl PgExecutor<'_>) -> Result<Vec<Runner>> {
    sqlx::query_as!(
        Runner,
        "SELECT id, kind, group_id, project_id, description, token_last4, tags, run_untagged, protected_only, paused,
                maximum_timeout_secs, host, created_at, contacted_at, public_key IS NOT NULL AS \"registered!\"
         FROM ci_runners WHERE kind = 'instance' ORDER BY id"
    )
    .fetch_all(e)
    .await
}

pub struct RunnerUpdate<'a> {
    pub description: &'a str,
    pub tags: &'a [String],
    pub run_untagged: bool,
    pub protected_only: bool,
    pub paused: bool,
    pub maximum_timeout_secs: Option<i32>,
    pub host: bool,
}

pub async fn update_runner(e: impl PgExecutor<'_>, id: i64, u: RunnerUpdate<'_>) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_runners SET description = $2, tags = $3, run_untagged = $4, protected_only = $5, paused = $6,
                               maximum_timeout_secs = $7, host = $8 WHERE id = $1",
        id,
        u.description,
        u.tags,
        u.run_untagged,
        u.protected_only,
        u.paused,
        u.maximum_timeout_secs,
        u.host
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Give a runner a new token. It also loses its key and its machine: it is
/// unregistered again (never contacted), so the new token registers a new
/// machine.
pub async fn set_runner_token(e: impl PgExecutor<'_>, id: i64, hash: &[u8], last4: &str) -> Result<()> {
    sqlx::query!(
        "WITH gone AS (DELETE FROM ci_runner_machines WHERE runner_id = $1)
         UPDATE ci_runners SET token_hash = $2, token_last4 = $3,
             contacted_at = NULL, public_key = NULL, key_registered_at = NULL
         WHERE id = $1",
        id,
        hash,
        last4
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete_runner(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM ci_runners WHERE id = $1", id).execute(e).await?;
    Ok(())
}

/// A runner's machine: what the forgust-runner there said of itself.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct RunnerMachine {
    pub runner_id: i64,
    pub version: String,
    pub platform: String,
    pub architecture: String,
    pub executor: String,
    pub ip_address: String,
    pub created_at: DateTime<Utc>,
    pub contacted_at: DateTime<Utc>,
    /// The name in its config (the host's by default).
    pub name: String,
    /// Its executors and their slots, as it last said.
    #[schema(value_type = Option<Vec<ExecutorSlots>>)]
    pub executors: Option<sqlx::types::Json<Vec<ExecutorSlots>>>,
    /// When its current (or last) connection started and ended.
    pub connected_at: Option<DateTime<Utc>>,
    pub disconnected_at: Option<DateTime<Utc>>,
    /// The caches its host keeps for jobs, as it last said.
    #[schema(value_type = Option<HostCache>)]
    pub cache: Option<sqlx::types::Json<HostCache>>,
    /// Its CPUs, memory and disks; missing: a runner that doesn't say.
    #[schema(value_type = Option<MachineResources>)]
    pub resources: Option<sqlx::types::Json<MachineResources>>,
}

#[derive(Default)]
pub struct MachineInfo<'a> {
    pub version: &'a str,
    pub platform: &'a str,
    pub architecture: &'a str,
    pub executor: &'a str,
    pub ip_address: &'a str,
}

/// A connected runner was heard from: it and its machine, whose `resources`
/// stay as they were when it doesn't say them.
pub async fn runner_heard(e: impl PgExecutor<'_>, runner_id: i64, resources: Option<&serde_json::Value>) -> Result<()> {
    sqlx::query!(
        "WITH r AS (UPDATE ci_runners SET contacted_at = now() WHERE id = $1)
         UPDATE ci_runner_machines SET contacted_at = now(), resources = coalesce($2, resources) WHERE runner_id = $1",
        runner_id,
        resources
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Create or refresh the runner's machine and mark the runner as contacted.
/// Empty info fields keep the stored values.
pub async fn touch_machine(e: impl PgExecutor<'_>, runner_id: i64, i: MachineInfo<'_>) -> Result<()> {
    sqlx::query!(
        "WITH r AS (UPDATE ci_runners SET contacted_at = now() WHERE id = $1)
         INSERT INTO ci_runner_machines (runner_id, version, platform, architecture, executor, ip_address)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (runner_id) DO UPDATE SET contacted_at = now(),
             version = CASE WHEN $2 = '' THEN ci_runner_machines.version ELSE $2 END,
             platform = CASE WHEN $3 = '' THEN ci_runner_machines.platform ELSE $3 END,
             architecture = CASE WHEN $4 = '' THEN ci_runner_machines.architecture ELSE $4 END,
             executor = CASE WHEN $5 = '' THEN ci_runner_machines.executor ELSE $5 END,
             ip_address = CASE WHEN $6 = '' THEN ci_runner_machines.ip_address ELSE $6 END",
        runner_id,
        i.version,
        i.platform,
        i.architecture,
        i.executor,
        i.ip_address
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn machine(e: impl PgExecutor<'_>, runner_id: i64) -> Result<Option<RunnerMachine>> {
    sqlx::query_as!(
        RunnerMachine,
        "SELECT runner_id, version, platform, architecture, executor, ip_address, created_at, contacted_at,
                name, executors AS \"executors: sqlx::types::Json<Vec<ExecutorSlots>>\", connected_at, disconnected_at,
                cache AS \"cache: sqlx::types::Json<HostCache>\",
                resources AS \"resources: sqlx::types::Json<MachineResources>\"
         FROM ci_runner_machines WHERE runner_id = $1",
        runner_id
    )
    .fetch_optional(e)
    .await
}

/// The machines of several runners, in one query (runner lists).
pub async fn machines_of(e: impl PgExecutor<'_>, runner_ids: &[i64]) -> Result<Vec<RunnerMachine>> {
    sqlx::query_as!(
        RunnerMachine,
        "SELECT runner_id, version, platform, architecture, executor, ip_address, created_at, contacted_at,
                name, executors AS \"executors: sqlx::types::Json<Vec<ExecutorSlots>>\", connected_at, disconnected_at,
                cache AS \"cache: sqlx::types::Json<HostCache>\",
                resources AS \"resources: sqlx::types::Json<MachineResources>\"
         FROM ci_runner_machines WHERE runner_id = ANY($1)",
        runner_ids
    )
    .fetch_all(e)
    .await
}

/// A runner's machine connected: its name, executors and resources. Returns
/// when, which names this connection for [`machine_disconnected`].
pub async fn machine_connected(
    e: impl PgExecutor<'_>,
    runner_id: i64,
    name: &str,
    executors: &serde_json::Value,
    resources: Option<&serde_json::Value>,
) -> Result<DateTime<Utc>> {
    sqlx::query_scalar!(
        r#"UPDATE ci_runner_machines SET name = $2, executors = $3, resources = $4, connected_at = clock_timestamp(),
                                         disconnected_at = NULL
           WHERE runner_id = $1 RETURNING connected_at AS "connected_at!""#,
        runner_id,
        name,
        executors,
        resources
    )
    .fetch_one(e)
    .await
}

/// Its host's caches, from a heartbeat.
pub async fn machine_cache(e: impl PgExecutor<'_>, runner_id: i64, cache: &serde_json::Value) -> Result<()> {
    sqlx::query!("UPDATE ci_runner_machines SET cache = $2 WHERE runner_id = $1", runner_id, cache).execute(e).await?;
    Ok(())
}

/// Its executors' free slots changed.
pub async fn machine_capacity(e: impl PgExecutor<'_>, runner_id: i64, executors: &serde_json::Value) -> Result<()> {
    sqlx::query!("UPDATE ci_runner_machines SET executors = $2 WHERE runner_id = $1", runner_id, executors).execute(e).await?;
    Ok(())
}

/// The connection that started at `connected_at` ended (not a newer one: the
/// runner may be back already).
pub async fn machine_disconnected(e: impl PgExecutor<'_>, runner_id: i64, connected_at: DateTime<Utc>) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_runner_machines SET disconnected_at = now() WHERE runner_id = $1 AND connected_at = $2",
        runner_id,
        connected_at
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Jobs running (or being canceled) on each of `runner_ids`: (runner, count),
/// runners with none left out.
pub async fn running_jobs_of(e: impl PgExecutor<'_>, runner_ids: &[i64]) -> Result<Vec<(i64, i64)>> {
    let rows = sqlx::query!(
        r#"SELECT runner_id AS "runner_id!", count(*) AS "n!" FROM ci_builds
           WHERE runner_id = ANY($1) AND status IN ('running', 'canceling') GROUP BY runner_id"#,
        runner_ids
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.runner_id, r.n)).collect())
}

/// A job a runner ran (its page).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct RunnerJob {
    pub id: i64,
    pub name: String,
    pub status: String,
    pub failure_reason: Option<String>,
    pub allow_failure: bool,
    pub project_id: i64,
    /// `group/project`
    pub project_path: String,
    pub pipeline_iid: i64,
    pub git_ref: String,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// The latest jobs of a runner, newest first; `before` (a job id) for the next page.
pub async fn runner_jobs(e: impl PgExecutor<'_>, runner_id: i64, before: Option<i64>, limit: i64) -> Result<Vec<RunnerJob>> {
    sqlx::query_as!(
        RunnerJob,
        r#"SELECT b.id, b.name, b.status, b.failure_reason, b.allow_failure, b.project_id, r.path AS project_path,
                  pl.iid AS pipeline_iid, pl.ref AS git_ref, b.created_at, b.started_at, b.finished_at
           FROM ci_builds b
           JOIN ci_pipelines pl ON pl.id = b.pipeline_id
           JOIN routes r ON r.source_type = 'project' AND r.source_id = b.project_id
           WHERE b.runner_id = $1 AND ($2::bigint IS NULL OR b.id < $2)
           ORDER BY b.id DESC LIMIT $3"#,
        runner_id,
        before,
        limit
    )
    .fetch_all(e)
    .await
}

/// A job a runner runs now, with what says where it is.
pub struct RunningJob {
    pub job: RunnerJob,
    /// See `add_build_phase`.
    pub phases: Option<serde_json::Value>,
    pub spec: serde_json::Value,
}

/// The jobs running (or being canceled) on a runner, the oldest first.
pub async fn running_jobs(e: impl PgExecutor<'_>, runner_id: i64) -> Result<Vec<RunningJob>> {
    let rows = sqlx::query!(
        r#"SELECT b.id, b.name, b.status, b.failure_reason, b.allow_failure, b.project_id, r.path AS project_path,
                  pl.iid AS pipeline_iid, pl.ref AS git_ref, b.created_at, b.started_at, b.finished_at, b.phases,
                  coalesce(b.spec, (SELECT d.spec FROM ci_job_definitions d WHERE d.id = b.definition_id)) AS "spec!"
           FROM ci_builds b
           JOIN ci_pipelines pl ON pl.id = b.pipeline_id
           JOIN routes r ON r.source_type = 'project' AND r.source_id = b.project_id
           WHERE b.runner_id = $1 AND b.status IN ('running', 'canceling')
           ORDER BY b.started_at, b.id"#,
        runner_id
    )
    .fetch_all(e)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| RunningJob {
            job: RunnerJob {
                id: r.id,
                name: r.name,
                status: r.status,
                failure_reason: r.failure_reason,
                allow_failure: r.allow_failure,
                project_id: r.project_id,
                project_path: r.project_path,
                pipeline_iid: r.pipeline_iid,
                git_ref: r.git_ref,
                created_at: r.created_at,
                started_at: r.started_at,
                finished_at: r.finished_at,
            },
            phases: r.phases,
            spec: r.spec,
        })
        .collect())
}

// ---------------------------------------------------------------- Forgust runners

/// What registering a Forgust runner with its token did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registration {
    Registered(i64),
    /// No runner has this token (never had, or it was already spent).
    UnknownToken,
}

/// Turn the runner holding `token_hash` into a Forgust runner bound to
/// `public_key`, and spend its token (replaced by `retired_token_hash`).
/// Run it in a transaction: the row is locked between the check and the update.
pub async fn register_forgust_runner(
    c: &mut PgConnection,
    token_hash: &[u8],
    public_key: &[u8],
    retired_token_hash: &[u8],
) -> Result<Registration> {
    let row = sqlx::query!(
        // a registered runner's token is spent: it never matches here
        "SELECT r.id FROM ci_runners r WHERE r.token_hash = $1 AND r.public_key IS NULL FOR UPDATE OF r",
        token_hash
    )
    .fetch_optional(&mut *c)
    .await?;
    let Some(row) = row else { return Ok(Registration::UnknownToken) };
    sqlx::query!(
        "UPDATE ci_runners SET public_key = $2, key_registered_at = now(),
                               token_hash = $3, token_last4 = ''
         WHERE id = $1",
        row.id,
        public_key,
        retired_token_hash
    )
    .execute(&mut *c)
    .await?;
    Ok(Registration::Registered(row.id))
}

/// Replace runner `id`'s public key, unless it isn't `old` any more (false).
pub async fn upgrade_forgust_runner_key(e: impl PgExecutor<'_>, id: i64, old: &[u8], new: &[u8]) -> Result<bool> {
    let r = sqlx::query!("UPDATE ci_runners SET public_key = $3 WHERE id = $1 AND public_key = $2", id, old, new).execute(e).await?;
    Ok(r.rows_affected() == 1)
}

/// The public key of Forgust runner `id`, if it is one.
pub async fn forgust_runner_key(e: impl PgExecutor<'_>, id: i64) -> Result<Option<Vec<u8>>> {
    sqlx::query_scalar!(
        r#"SELECT public_key AS "public_key!" FROM ci_runners
           WHERE id = $1 AND public_key IS NOT NULL"#,
        id
    )
    .fetch_optional(e)
    .await
}

// ---------------------------------------------------------------- pipelines

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Pipeline {
    pub id: i64,
    pub project_id: i64,
    pub iid: i64,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub tag: bool,
    pub sha: String,
    pub before_sha: String,
    /// `push`, `web`, `api`, `schedule`, `merge_request_event`, `workflow`.
    pub source: String,
    pub status: String,
    pub protected: bool,
    pub merge_request_id: Option<i64>,
    pub schedule_id: Option<i64>,
    pub user_id: Option<i64>,
    pub username: Option<String>,
    /// Subject of the commit, stored at creation.
    pub commit_title: Option<String>,
    pub yaml_errors: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// How long it ran before `running_since`: [`Pipeline::duration`] adds them up.
    #[serde(skip)]
    pub ran_secs: f64,
    /// When a runner took the first job since it last stopped ([`claim`]);
    /// None once it stops ([`set_pipeline_status`]).
    #[serde(skip)]
    pub running_since: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    /// The `name:` of the `.forgust/workflows` file the pipeline was made from.
    pub workflow: String,
    /// That workflow's file, e.g. `.forgust/workflows/ci.yml`; empty for
    /// Forgust's own (built-in Renovate, scanners), which it writes itself.
    pub workflow_file: String,
}

impl Pipeline {
    /// How long it ran so far, in seconds: not the hours before a job was
    /// retried, nor those it waited for someone. None before it starts.
    pub fn duration(&self) -> Option<f64> {
        self.started_at.map(|_| match self.counts_from() {
            Some(from) => (Utc::now() - from).num_milliseconds().max(0) as f64 / 1000.0,
            None => (self.ran_secs * 1000.0).round() / 1000.0,
        })
    }

    /// While it runs, the moment its duration counts from: when it would have
    /// started had it never stopped.
    pub fn counts_from(&self) -> Option<DateTime<Utc>> {
        self.running_since.map(|since| since - chrono::Duration::milliseconds((self.ran_secs * 1000.0).round() as i64))
    }
}

pub struct NewPipeline<'a> {
    pub project_id: i64,
    pub iid: i64,
    pub git_ref: &'a str,
    pub tag: bool,
    pub sha: &'a str,
    pub before_sha: &'a str,
    pub source: &'a str,
    pub protected: bool,
    pub merge_request_id: Option<i64>,
    pub schedule_id: Option<i64>,
    pub user_id: Option<i64>,
    pub yaml_errors: Option<&'a str>,
    pub variables_enc: Option<&'a str>,
    pub commit_title: Option<&'a str>,
    /// The workflow's name and file (empty for a workflow Forgust writes
    /// itself).
    pub workflow: (&'a str, &'a str),
    /// The pipeline whose end started it, and how that one ended.
    pub upstream: Option<(i64, &'a str)>,
    /// Whether another workflow starts when it ends.
    pub followed: bool,
    /// Whether it tests a merge train's commit.
    pub merge_train: bool,
}

/// Whether the pipeline tests a merge train's commit.
pub async fn is_merge_train(e: impl PgExecutor<'_>, id: i64) -> Result<bool> {
    sqlx::query_scalar!("SELECT merge_train FROM ci_pipelines WHERE id = $1", id).fetch_one(e).await
}

/// `id` ended: whether workflows start then, which it now owes ([`follow_ups_done`]).
pub async fn follow_ups_due(e: impl PgExecutor<'_>, id: i64) -> Result<bool> {
    let n = sqlx::query!("UPDATE ci_pipelines SET follow_ups_due = follow_ups_due + 1 WHERE id = $1 AND followed", id).execute(e).await?;
    Ok(n.rows_affected() > 0)
}

/// The workflows one end of `id` starts were started.
pub async fn follow_ups_done(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    // what [`follow_ups_failed`] said is over
    sqlx::query!(
        "UPDATE ci_pipelines p SET follow_ups_due = greatest(follow_ups_due - 1, 0),
                follow_ups_failed = false, yaml_errors = CASE WHEN follow_ups_failed THEN NULL ELSE yaml_errors END
          WHERE id = $1",
        id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// The workflows of a pipeline that passed can't be started: why, for its page. It then fails
/// ([`set_pipeline_status`]): what waits for them would wait for ever, or go on without them.
pub async fn follow_ups_failed(e: impl PgExecutor<'_>, id: i64, why: &str) -> Result<()> {
    sqlx::query!("UPDATE ci_pipelines SET follow_ups_failed = true, yaml_errors = $2, follow_ups_due = greatest(follow_ups_due - 1, 0) WHERE id = $1", id, why)
        .execute(e)
        .await?;
    Ok(())
}

/// Whether the workflow `file` started already, after another one, for a later commit of the
/// ref (and merge request) of `p`: one whose first pipeline is newer than its own.
pub async fn followed_by_newer(e: impl PgExecutor<'_>, p: &Pipeline, file: &str) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM ci_pipelines q, (SELECT commit_order(id, first_pipeline_id) AS place FROM ci_pipelines WHERE id = $2) own
              WHERE q.project_id = $1 AND q.ref = $3 AND q.tag = $4 AND q.merge_request_id IS NOT DISTINCT FROM $5
                AND q.source = 'workflow' AND q.workflow_file = $6 AND q.sha <> $7
                -- its own id is newer still: what the index reads
                AND q.id > own.place AND q.first_pipeline_id > own.place) AS "newer!""#,
        p.project_id,
        p.id,
        p.git_ref,
        p.tag,
        p.merge_request_id,
        file,
        p.sha
    )
    .fetch_one(e)
    .await
}

/// Whether the pipeline failed only as the workflows that follow it could not be started.
pub async fn could_not_follow(e: impl PgExecutor<'_>, id: i64) -> Result<bool> {
    sqlx::query_scalar!("SELECT follow_ups_failed FROM ci_pipelines WHERE id = $1", id).fetch_one(e).await
}

/// The workflows of `id` that could not be started ([`follow_ups_failed`]) are to start again:
/// it passed. Whether that is what it failed for.
pub async fn follow_ups_again(c: &mut PgConnection, id: i64) -> Result<bool> {
    let n = sqlx::query!(
        "UPDATE ci_pipelines SET yaml_errors = NULL, follow_ups_failed = false
          WHERE id = $1 AND follow_ups_failed AND status = 'failed'",
        id
    )
    .execute(&mut *c)
    .await?;
    if n.rows_affected() == 0 {
        return Ok(false);
    }
    // those made and canceled then don't count as started
    sqlx::query!(
        "UPDATE ci_pipelines SET upstream_conclusion = NULL
          WHERE upstream_pipeline_id = $1 AND upstream_conclusion = 'success' AND status = 'canceled'",
        id
    )
    .execute(&mut *c)
    .await?;
    set_pipeline_status(&mut *c, id, "success").await
}

/// A pipeline another one's end started.
#[derive(Debug, Clone)]
pub struct FollowUp {
    pub id: i64,
    pub workflow_file: String,
    pub status: String,
}

/// The pipelines `id` started already, when it ended with `conclusion`.
pub async fn follow_ups(e: impl PgExecutor<'_>, id: i64, conclusion: &str) -> Result<Vec<FollowUp>> {
    sqlx::query_as!(
        FollowUp,
        "SELECT id, workflow_file, status FROM ci_pipelines WHERE upstream_pipeline_id = $1 AND upstream_conclusion = $2",
        id,
        conclusion
    )
    .fetch_all(e)
    .await
}

/// How many pipelines before `id` started one another, up to it.
pub async fn upstream_depth(e: impl PgExecutor<'_>, id: i64) -> Result<i64> {
    sqlx::query_scalar!(
        r#"WITH RECURSIVE up AS (
             SELECT upstream_pipeline_id AS id FROM ci_pipelines WHERE id = $1
             UNION ALL
             SELECT p.upstream_pipeline_id FROM up JOIN ci_pipelines p ON p.id = up.id
           ) SELECT count(id) AS "n!" FROM up"#,
        id
    )
    .fetch_one(e)
    .await
}

/// The pipeline whose end started `id`.
pub async fn upstream_of(e: impl PgExecutor<'_>, id: i64) -> Result<Option<WorkflowPipeline>> {
    sqlx::query_as!(
        WorkflowPipeline,
        "SELECT u.id, u.iid, u.workflow, u.status FROM ci_pipelines p JOIN ci_pipelines u ON u.id = p.upstream_pipeline_id WHERE p.id = $1",
        id
    )
    .fetch_optional(e)
    .await
}

/// Older unfinished pipelines a new one makes redundant: same branch, same kind
/// (pushes, or the same merge request's), another commit, none of whose jobs
/// has started.
pub async fn redundant_pipelines(e: impl PgExecutor<'_>, newer: &Pipeline) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM ci_pipelines
          WHERE project_id = $1 AND ref = $2 AND NOT tag AND id < $3 AND sha <> $4 AND source = $5
            AND merge_request_id IS NOT DISTINCT FROM $6
            -- one workflow's pipelines never cancel another's
            AND workflow_file = (SELECT workflow_file FROM ci_pipelines WHERE id = $3)
            AND status IN ('created', 'waiting_for_resource', 'preparing', 'pending', 'running')
            AND NOT EXISTS (SELECT 1 FROM ci_builds b
                             WHERE b.pipeline_id = ci_pipelines.id AND NOT b.retried AND b.started_at IS NOT NULL)
          ORDER BY id",
        newer.project_id,
        newer.git_ref,
        newer.id,
        newer.sha,
        newer.source,
        newer.merge_request_id
    )
    .fetch_all(e)
    .await
}

pub async fn insert_pipeline(e: impl PgExecutor<'_>, p: NewPipeline<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO ci_pipelines (project_id, iid, ref, tag, sha, before_sha, source, protected, merge_request_id, schedule_id,
                                   user_id, yaml_errors, variables_enc, commit_title, status, workflow, workflow_file,
                                   upstream_pipeline_id, upstream_conclusion, followed, merge_train, first_pipeline_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                 CASE WHEN $12::text IS NULL THEN 'created' ELSE 'failed' END, $15, $16, $17, $18, $19, $20,
                 (SELECT commit_order(id, first_pipeline_id) FROM ci_pipelines WHERE id = $17))
         RETURNING id",
        p.project_id,
        p.iid,
        p.git_ref,
        p.tag,
        p.sha,
        p.before_sha,
        p.source,
        p.protected,
        p.merge_request_id,
        p.schedule_id,
        p.user_id,
        p.yaml_errors,
        p.variables_enc,
        p.commit_title,
        p.workflow.0,
        p.workflow.1,
        p.upstream.map(|(id, _)| id),
        p.upstream.map(|(_, conclusion)| conclusion),
        p.followed,
        p.merge_train
    )
    .fetch_one(e)
    .await
}

/// Whether the merge request has had a pipeline yet.
pub async fn mr_has_pipeline(e: impl PgExecutor<'_>, mr_id: i64) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM ci_pipelines WHERE merge_request_id = $1 AND source = 'merge_request_event') AS "x!""#,
        mr_id
    )
    .fetch_one(e)
    .await
}

/// How the pipeline before this one ended (`success` or `failed`; canceled,
/// skipped ones are not counted, nor the instance's own:
/// dependency updates and security scans): the one before of the same
/// workflow, on the same ref and for the same merge request (a branch's pipelines and its merge
/// request's are two series).
pub async fn previous_status(e: impl PgExecutor<'_>, p: &Pipeline) -> Result<Option<String>> {
    sqlx::query_scalar!(
        "SELECT status FROM ci_pipelines
          WHERE project_id = $1 AND ref = $2 AND tag = $3 AND merge_request_id IS NOT DISTINCT FROM $4 AND id < $5
            AND status IN ('success', 'failed') AND NOT is_system_source(source) AND workflow_file = $6
          ORDER BY id DESC LIMIT 1",
        p.project_id,
        p.git_ref,
        p.tag,
        p.merge_request_id,
        p.id,
        p.workflow_file
    )
    .fetch_optional(e)
    .await
}

/// Record how the pipeline ended (`success` or `failed`) for its notifications,
/// and return what was recorded before (none: it ends for the first time).
pub async fn set_notified_status(e: impl PgExecutor<'_>, pipeline_id: i64, status: &str) -> Result<Option<String>> {
    sqlx::query_scalar!(
        "UPDATE ci_pipelines p SET notified_status = $2
           FROM (SELECT id, notified_status FROM ci_pipelines WHERE id = $1 FOR UPDATE) before
          WHERE p.id = before.id
      RETURNING before.notified_status",
        pipeline_id,
        status
    )
    .fetch_one(e)
    .await
}

pub async fn pipeline(e: impl PgExecutor<'_>, id: i64) -> Result<Option<Pipeline>> {
    sqlx::query_as!(
        Pipeline,
        "SELECT p.id, p.project_id, p.iid, p.ref AS git_ref, p.tag, p.sha, p.before_sha, p.source, p.status, p.protected,
                    p.merge_request_id, p.schedule_id, p.user_id, u.username AS \"username?\", p.commit_title, p.yaml_errors, p.created_at,
                    p.started_at, p.finished_at, p.ran_secs, p.running_since, p.updated_at, p.workflow, p.workflow_file
             FROM ci_pipelines p LEFT JOIN users u ON u.id = p.user_id WHERE p.id = $1",
        id
    )
    .fetch_optional(e)
    .await
}

pub async fn pipeline_by_iid(e: impl PgExecutor<'_>, project_id: i64, iid: i64) -> Result<Option<Pipeline>> {
    sqlx::query_as!(
        Pipeline,
        "SELECT p.id, p.project_id, p.iid, p.ref AS git_ref, p.tag, p.sha, p.before_sha, p.source, p.status, p.protected,
                    p.merge_request_id, p.schedule_id, p.user_id, u.username AS \"username?\", p.commit_title, p.yaml_errors, p.created_at,
                    p.started_at, p.finished_at, p.ran_secs, p.running_since, p.updated_at, p.workflow, p.workflow_file
             FROM ci_pipelines p LEFT JOIN users u ON u.id = p.user_id WHERE p.project_id = $1 AND p.iid = $2",
        project_id,
        iid
    )
    .fetch_optional(e)
    .await
}

pub async fn pipeline_variables(e: impl PgExecutor<'_>, id: i64) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!("SELECT variables_enc FROM ci_pipelines WHERE id = $1", id).fetch_optional(e).await?.flatten())
}

/// Statuses of a pipeline that is not finished yet.
pub const ACTIVE: &[&str] = &["created", "waiting_for_resource", "preparing", "pending", "running", "scheduled", "manual"];

/// Newest first; filters are optional (`None` or empty matches everything).
#[allow(clippy::too_many_arguments)]
pub async fn list_pipelines(
    e: impl PgExecutor<'_>,
    project_id: i64,
    git_ref: Option<&str>,
    status: Option<&str>,
    sha: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Pipeline>> {
    sqlx::query_as!(
        Pipeline,
        "SELECT p.id, p.project_id, p.iid, p.ref AS git_ref, p.tag, p.sha, p.before_sha, p.source, p.status, p.protected,
                    p.merge_request_id, p.schedule_id, p.user_id, u.username AS \"username?\", p.commit_title, p.yaml_errors, p.created_at,
                    p.started_at, p.finished_at, p.ran_secs, p.running_since, p.updated_at, p.workflow, p.workflow_file
             FROM ci_pipelines p LEFT JOIN users u ON u.id = p.user_id WHERE p.project_id = $1 AND ($2::text IS NULL OR p.ref = $2) AND ($3::text IS NULL OR p.status = $3)
               AND ($4::text IS NULL OR p.sha = $4)
               -- built-in Renovate and security runs show in the full list, never as a ref's or commit's pipeline
               AND (($2::text IS NULL AND $4::text IS NULL) OR NOT is_system_source(p.source))
             ORDER BY p.id DESC LIMIT $5 OFFSET $6",
        project_id,
        git_ref,
        status,
        sha,
        limit,
        offset
    )
    .fetch_all(e)
    .await
}

/// The newest pipeline of a ref, for who reads one alone: not one that follows
/// another, whose success would hide the failure that started it.
pub async fn latest_pipeline(e: impl PgExecutor<'_>, project_id: i64, git_ref: &str) -> Result<Option<Pipeline>> {
    sqlx::query_as!(
        Pipeline,
        "SELECT p.id, p.project_id, p.iid, p.ref AS git_ref, p.tag, p.sha, p.before_sha, p.source, p.status, p.protected,
                p.merge_request_id, p.schedule_id, p.user_id, u.username AS \"username?\", p.commit_title, p.yaml_errors, p.created_at,
                p.started_at, p.finished_at, p.ran_secs, p.running_since, p.updated_at, p.workflow, p.workflow_file
           FROM ci_pipelines p LEFT JOIN users u ON u.id = p.user_id
          WHERE p.project_id = $1 AND p.ref = $2
            AND starts_commit(p.source)
          ORDER BY p.id DESC LIMIT 1",
        project_id,
        git_ref
    )
    .fetch_optional(e)
    .await
}

/// The pipelines a schedule started, newest first (whatever its branch is now).
pub async fn schedule_pipelines(
    e: impl PgExecutor<'_>,
    project_id: i64,
    schedule_id: i64,
    limit: i64,
    offset: i64,
) -> Result<Vec<Pipeline>> {
    sqlx::query_as!(
        Pipeline,
        "SELECT p.id, p.project_id, p.iid, p.ref AS git_ref, p.tag, p.sha, p.before_sha, p.source, p.status, p.protected,
                p.merge_request_id, p.schedule_id, p.user_id, u.username AS \"username?\", p.commit_title, p.yaml_errors, p.created_at,
                p.started_at, p.finished_at, p.ran_secs, p.running_since, p.updated_at, p.workflow, p.workflow_file
         FROM ci_pipelines p LEFT JOIN users u ON u.id = p.user_id
         WHERE p.project_id = $1 AND p.schedule_id = $2
         ORDER BY p.id DESC LIMIT $3 OFFSET $4",
        project_id,
        schedule_id,
        limit,
        offset
    )
    .fetch_all(e)
    .await
}

/// The newest pipeline of each of these commits (not Forgust's own: as
/// `list_pipelines` by sha), for lists.
pub async fn newest_pipelines_of(e: impl PgExecutor<'_>, project_id: i64, shas: &[String]) -> Result<Vec<Pipeline>> {
    sqlx::query_as!(
        Pipeline,
        "SELECT DISTINCT ON (p.sha) p.id, p.project_id, p.iid, p.ref AS git_ref, p.tag, p.sha, p.before_sha, p.source, p.status, p.protected,
                p.merge_request_id, p.schedule_id, p.user_id, u.username AS \"username?\", p.commit_title, p.yaml_errors, p.created_at,
                p.started_at, p.finished_at, p.ran_secs, p.running_since, p.updated_at, p.workflow, p.workflow_file
         FROM ci_pipelines p LEFT JOIN users u ON u.id = p.user_id
         WHERE p.project_id = $1 AND p.sha = ANY($2) AND starts_commit(p.source)
         ORDER BY p.sha, p.id DESC",
        project_id,
        shas
    )
    .fetch_all(e)
    .await
}

pub async fn pipelines_of_mr(
    e: impl PgExecutor<'_>,
    mr_id: i64,
    source_branch: &str,
    project_id: i64,
    limit: i64,
) -> Result<Vec<Pipeline>> {
    sqlx::query_as!(
        Pipeline,
        "SELECT p.id, p.project_id, p.iid, p.ref AS git_ref, p.tag, p.sha, p.before_sha, p.source, p.status, p.protected,
                    p.merge_request_id, p.schedule_id, p.user_id, u.username AS \"username?\", p.commit_title, p.yaml_errors, p.created_at,
                    p.started_at, p.finished_at, p.ran_secs, p.running_since, p.updated_at, p.workflow, p.workflow_file
             FROM ci_pipelines p LEFT JOIN users u ON u.id = p.user_id WHERE p.merge_request_id = $1 OR (p.project_id = $3 AND p.ref = $2 AND NOT p.tag AND is_ref_pipeline(p.source, p.merge_request_id) AND NOT is_system_source(p.source))
             ORDER BY p.id DESC LIMIT $4",
        mr_id,
        source_branch,
        project_id,
        limit
    )
    .fetch_all(e)
    .await
}

/// What a commit's pipelines say together, one per workflow (the newest of
/// each): failed when one failed, canceled when one was, still going while
/// one is, success once all passed. Skipped pipelines count only when every
/// one was skipped. None for no pipeline.
pub fn combined_status<'a>(statuses: impl IntoIterator<Item = &'a str>) -> Option<&'static str> {
    let statuses: Vec<&str> = statuses.into_iter().collect();
    let has = |s: &str| statuses.contains(&s);
    Some(match () {
        _ if statuses.is_empty() => return None,
        _ if has("failed") => "failed",
        _ if has("canceled") => "canceled",
        _ if has("running") || has("canceling") => "running",
        _ if has("pending") || has("preparing") || has("created") => "pending",
        _ if has("waiting_for_resource") => "waiting_for_resource",
        _ if has("scheduled") => "scheduled",
        _ if has("manual") => "manual",
        _ if has("success") => "success",
        _ => "skipped",
    })
}

/// A workflow's pipeline: its newest for a commit, or the one another followed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct WorkflowPipeline {
    #[serde(skip)]
    pub id: i64,
    pub iid: i64,
    /// The workflow's name.
    pub workflow: String,
    pub status: String,
}

/// One per workflow, by its name.
pub(crate) fn by_name(mut pipelines: Vec<WorkflowPipeline>) -> Vec<WorkflowPipeline> {
    pipelines.sort_by(|a, b| (&a.workflow, a.id).cmp(&(&b.workflow, b.id)));
    pipelines
}

/// A commit's pipelines, combined ([`combined_status`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitCi {
    pub status: String,
    /// One per workflow, by its name.
    pub pipelines: Vec<WorkflowPipeline>,
}

/// A commit's status for commit lists.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct CommitStatus {
    pub sha: String,
    /// What its workflows' pipelines say together: failed when one failed.
    pub status: String,
    /// The newest pipeline that tells it, where a link leads.
    pub pipeline_iid: i64,
    /// The newest pipeline of each of its workflows, by name.
    pub pipelines: Vec<WorkflowPipeline>,
    /// With `ref`: what the pipelines of its push there say, none where that started none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_ref: Option<RefStatus>,
}

/// What the workflows a push to a branch started at a commit say together.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct RefStatus {
    pub status: String,
    /// The newest pipeline that tells it, where a link leads.
    pub pipeline_iid: i64,
}

/// One status per sha, for commit lists: its pipelines combined, one per
/// workflow (merge request and branch pipelines alike; Forgust's own aside),
/// and the newest pipeline that tells it, where a link leads: the one that
/// failed, not a newer one that passed.
pub async fn statuses_for_shas(e: impl PgExecutor<'_>, project_id: i64, shas: &[String]) -> Result<Vec<CommitStatus>> {
    let rows = sqlx::query!(
        r#"SELECT DISTINCT ON (sha, coalesce(workflow_file, '')) sha, status, iid, id, workflow
             FROM ci_pipelines WHERE project_id = $1 AND sha = ANY ($2) AND NOT is_system_source(source)
            ORDER BY sha, coalesce(workflow_file, ''), id DESC"#,
        project_id,
        shas
    )
    .fetch_all(e)
    .await?;
    let mut by_sha: std::collections::BTreeMap<String, Vec<WorkflowPipeline>> = Default::default();
    for r in rows {
        by_sha.entry(r.sha).or_default().push(WorkflowPipeline { id: r.id, iid: r.iid, workflow: r.workflow, status: r.status });
    }
    Ok(by_sha
        .into_iter()
        .filter_map(|(sha, pipelines)| {
            let (pipeline_iid, status) = told(pipelines.iter().map(|p| (p.iid, p.id, p.status.as_str())))?;
            Some(CommitStatus { sha, status: status.to_owned(), pipeline_iid, pipelines: by_name(pipelines), on_ref: None })
        })
        .collect())
}

/// What the workflows a push to this branch started at each of these commits say together, each by
/// its newest pipeline there (one run again by hand counts): whether the commit broke the branch. A
/// tag's pipelines, a schedule's own, a merge request's and those of other branches say nothing of it.
pub async fn statuses_on_ref(
    e: impl PgExecutor<'_>,
    project_id: i64,
    shas: &[String],
    branch: &str,
) -> Result<std::collections::HashMap<String, RefStatus>> {
    let rows = sqlx::query!(
        r#"SELECT DISTINCT ON (p.sha, coalesce(p.workflow_file, '')) p.sha, p.status, p.iid, p.id
             FROM ci_pipelines p
            WHERE p.project_id = $1 AND p.sha = ANY ($2) AND p.ref = $3 AND NOT p.tag
              AND NOT is_system_source(p.source) AND is_ref_pipeline(p.source, p.merge_request_id)
              AND EXISTS (SELECT 1 FROM ci_pipelines q
                           WHERE q.project_id = $1 AND q.sha = p.sha AND q.ref = $3 AND NOT q.tag AND q.source IN ('push', 'workflow')
                             AND coalesce(q.workflow_file, '') = coalesce(p.workflow_file, ''))
            ORDER BY p.sha, coalesce(p.workflow_file, ''), p.id DESC"#,
        project_id,
        shas,
        branch
    )
    .fetch_all(e)
    .await?;
    let mut by_sha: std::collections::HashMap<String, Vec<(i64, i64, String)>> = Default::default();
    for r in rows {
        by_sha.entry(r.sha).or_default().push((r.iid, r.id, r.status));
    }
    Ok(by_sha
        .into_iter()
        .filter_map(|(sha, pls)| {
            let (pipeline_iid, status) = told(pls.iter().map(|(iid, id, status)| (*iid, *id, status.as_str())))?;
            Some((sha, RefStatus { status: status.to_owned(), pipeline_iid }))
        })
        .collect())
}

/// What pipelines say together, one per workflow ([`combined_status`]), and the newest of those that
/// tell it (each given with its id and status), where a link leads: the one that failed or still
/// runs, not a newer one that passed. None for no pipeline.
pub fn told<'a, T>(pls: impl IntoIterator<Item = (T, i64, &'a str)>) -> Option<(T, &'static str)> {
    let pls: Vec<(T, i64, &str)> = pls.into_iter().collect();
    let status = combined_status(pls.iter().map(|(_, _, s)| *s))?;
    let tells = pls.into_iter().filter(|(_, _, s)| combined_status([*s]) == Some(status));
    tells.max_by_key(|(_, id, _)| *id).map(|(t, _, _)| (t, status))
}

/// A pipeline of a project's default branch at its newest commit, the newest of its workflow.
#[derive(Debug, Clone)]
pub struct BranchPipeline {
    pub project_id: i64,
    pub id: i64,
    pub iid: i64,
    pub status: String,
    pub git_ref: String,
    pub created_at: DateTime<Utc>,
}

/// Each of these projects' default branch at its newest commit: its pipelines there, the newest of
/// each workflow (not a tag's, not Forgust's own runs), which [`told`] reads together.
pub async fn branch_pipelines(e: impl PgExecutor<'_>, ids: &[i64]) -> Result<Vec<BranchPipeline>> {
    sqlx::query_as!(
        BranchPipeline,
        r#"SELECT DISTINCT ON (pr.id, coalesce(p.workflow_file, '')) pr.id AS "project_id!", p.id, p.iid, p.status, p.ref AS git_ref, p.created_at
             FROM projects pr
             CROSS JOIN LATERAL (
               SELECT q.sha FROM ci_pipelines q
                WHERE q.project_id = pr.id AND q.ref = coalesce(pr.default_branch, 'main') AND NOT q.tag AND starts_commit(q.source)
                ORDER BY q.id DESC LIMIT 1
             ) n
             JOIN ci_pipelines p ON p.project_id = pr.id AND p.sha = n.sha AND p.ref = coalesce(pr.default_branch, 'main')
              AND NOT p.tag AND NOT is_system_source(p.source)
            WHERE pr.id = ANY($1)
            ORDER BY pr.id, coalesce(p.workflow_file, ''), p.id DESC"#,
        ids
    )
    .fetch_all(e)
    .await
}

/// A workflow's job as it last ran, and the pipeline that ran it.
#[derive(Debug, Clone)]
pub struct LastJob {
    pub id: i64,
    /// Its key in its workflow's file: a `matrix` makes several jobs of one.
    pub key: String,
    pub name: String,
    pub status: String,
    pub allow_failure: bool,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub pipeline_iid: i64,
    pub pipeline_status: String,
    pub pipeline_created_at: DateTime<Utc>,
    pub sha: String,
    pub workflow: String,
    pub workflow_file: String,
}

/// Each workflow's jobs as they last ran for a commit: in its newest pipeline that has them (its
/// branch's, else another's or a tag's of the same commit), else in the newest of its branch's from
/// before it (not a tag's, among its 200 newest) where they went through, since a job runs only
/// when its `paths` change. A `matrix`'s are all from the same
/// pipeline, but one of them that did not run there (skipped, canceled) is as it last went
/// through before, when it did. The newest pipeline first, the jobs of each in its order.
pub async fn last_jobs(e: impl PgExecutor<'_>, project_id: i64, sha: &str, branch: &str, taken: DateTime<Utc>) -> Result<Vec<LastJob>> {
    sqlx::query_as!(
        LastJob,
        r#"WITH p AS (
             (SELECT id, iid, sha, status, created_at, workflow, workflow_file, false AS before, ref = $3 AND NOT tag AS own FROM ci_pipelines
               WHERE project_id = $1 AND sha = $2 AND NOT is_system_source(source)
               ORDER BY id DESC LIMIT 50)
             UNION ALL
             -- before the commit's first pipeline on the branch, and before it was taken to map (a
             -- commit may have no pipeline): those of later commits are not the commit's, those of
             -- another ref (a merge request's, from before it landed) do not order the branch's
             (SELECT id, iid, sha, status, created_at, workflow, workflow_file, true, true FROM ci_pipelines
               WHERE project_id = $1 AND ref = $3 AND NOT tag AND NOT is_system_source(source)
                 AND id < ALL (SELECT m.id FROM ci_pipelines m WHERE m.project_id = $1 AND m.sha = $2 AND m.ref = $3 AND NOT m.tag)
                 AND created_at <= $4
               ORDER BY id DESC LIMIT 200)
           ), pb AS (
             SELECT p.id AS pipeline_id, p.iid, p.sha, p.status AS pipeline_status, p.created_at, p.workflow, p.workflow_file, p.before, p.own,
                    b.id, b.name, b.status, b.allow_failure, b.started_at, b.finished_at, b.depth, b.spec, b.definition_id
               FROM p JOIN ci_builds b ON b.pipeline_id = p.id
              WHERE NOT b.retried
           ), defs AS (
             -- the jobs of many pipelines share a definition: its key read once
             SELECT id, spec -> 'forgust_workflow' ->> 'key' AS key FROM ci_job_definitions
              WHERE id IN (SELECT definition_id FROM pb WHERE spec IS NULL)
           ), j AS (
             -- keyed before anything is told apart: two keys may have had the same name
             SELECT pipeline_id, iid, sha, pipeline_status, created_at, workflow, workflow_file, before, own,
                    pb.id, name, status, allow_failure, started_at, finished_at, depth,
                    CASE WHEN pb.spec IS NULL THEN d.key ELSE pb.spec -> 'forgust_workflow' ->> 'key' END AS key,
                    status IN ('success', 'failed') AS done
               FROM pb LEFT JOIN defs d ON d.id = pb.definition_id
           ), chosen AS (
             -- a key's pipeline: the commit's newest that has it, its branch's first, else the newest before
             -- where it went through
             SELECT DISTINCT ON (workflow_file, key) workflow_file, key, pipeline_id
               FROM j WHERE key IS NOT NULL AND (NOT before OR done)
              ORDER BY workflow_file, key, before, own DESC, pipeline_id DESC
           ), prev AS (
             -- each job as it last went through before the commit: for one of the commit's (which may be
             -- another ref's), any of the branch's before it; for one before, older than its own, as its
             -- key's pipeline is the newest before where it went through
             SELECT DISTINCT ON (workflow_file, key, name) * FROM j
              WHERE before AND done AND key IS NOT NULL
              ORDER BY workflow_file, key, name, pipeline_id DESC
           ), last AS (
             -- its jobs there; one that did not run is as it last went through, else the commit's says
             -- it did not run, and one before is not there
             SELECT x.*
               FROM j c JOIN chosen USING (workflow_file, key, pipeline_id)
               LEFT JOIN prev ON prev.workflow_file = c.workflow_file AND prev.key = c.key AND prev.name = c.name
                AND CASE WHEN c.before THEN NOT c.done ELSE c.status IN ('skipped', 'canceled') END
               CROSS JOIN LATERAL (
                 SELECT prev.* WHERE prev.id IS NOT NULL
                 UNION ALL
                 SELECT c.* WHERE prev.id IS NULL AND (c.done OR NOT c.before)
               ) x
           )
           SELECT id AS "id!", key AS "key!", name AS "name!", status AS "status!", allow_failure AS "allow_failure!", started_at, finished_at,
                  iid AS "pipeline_iid!", pipeline_status AS "pipeline_status!", created_at AS "pipeline_created_at!", sha AS "sha!",
                  workflow AS "workflow!", workflow_file AS "workflow_file!"
             FROM last
            ORDER BY pipeline_id DESC, depth, id"#,
        project_id,
        sha,
        branch,
        taken
    )
    .fetch_all(e)
    .await
}

/// The jobs of these pipelines that failed (their latest attempts), but those allowed to: each as
/// [`last_jobs`] tells it, in its pipeline's order.
pub async fn failed_jobs(e: impl PgExecutor<'_>, pipelines: &[i64]) -> Result<Vec<LastJob>> {
    sqlx::query_as!(
        LastJob,
        r#"SELECT b.id, j.key AS "key!", b.name, b.status, b.allow_failure, b.started_at, b.finished_at,
                  p.iid AS pipeline_iid, p.status AS pipeline_status, p.created_at AS pipeline_created_at, p.sha,
                  p.workflow AS "workflow!", p.workflow_file AS "workflow_file!"
             FROM ci_builds b
             JOIN ci_pipelines p ON p.id = b.pipeline_id AND p.workflow IS NOT NULL AND p.workflow_file IS NOT NULL
             LEFT JOIN ci_job_definitions d ON d.id = b.definition_id
            CROSS JOIN LATERAL (SELECT coalesce(b.spec, d.spec) -> 'forgust_workflow' ->> 'key' AS key) j
            WHERE b.pipeline_id = ANY($1) AND NOT b.retried AND b.status = 'failed' AND NOT b.allow_failure AND j.key IS NOT NULL
            ORDER BY b.pipeline_id, b.depth, b.id"#,
        pipelines
    )
    .fetch_all(e)
    .await
}

/// The commit a branch (or a tag) last had a pipeline for, Forgust's own apart, and when.
pub async fn newest_commit(e: impl PgExecutor<'_>, project_id: i64, git_ref: &str, tag: bool) -> Result<Option<(String, DateTime<Utc>)>> {
    let row = sqlx::query!(
        "SELECT sha, created_at FROM ci_pipelines WHERE project_id = $1 AND ref = $2 AND tag = $3 AND starts_commit(source) ORDER BY id DESC LIMIT 1",
        project_id,
        git_ref,
        tag
    )
    .fetch_optional(e)
    .await?;
    Ok(row.map(|r| (r.sha, r.created_at)))
}

/// Those of these projects where a job of the default branch may fail now: one failed (its last
/// attempt, not allowed to) in a pipeline [`last_jobs`] reads there, the branch's newest or its
/// newest commit's. The others' branch is as its newest pipeline says, with no more to read.
pub async fn may_fail_on_default_branch(e: impl PgExecutor<'_>, ids: &[i64]) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        r#"SELECT pr.id AS "id!"
             FROM projects pr
             CROSS JOIN LATERAL (
               SELECT p.sha FROM ci_pipelines p
                WHERE p.project_id = pr.id AND p.ref = coalesce(pr.default_branch, 'main') AND NOT p.tag AND starts_commit(p.source)
                ORDER BY p.id DESC LIMIT 1
             ) n
            WHERE pr.id = ANY($1) AND EXISTS (
              SELECT 1 FROM ci_builds b
               WHERE b.status = 'failed' AND NOT b.retried AND NOT b.allow_failure AND b.pipeline_id IN (
                 (SELECT p.id FROM ci_pipelines p
                   WHERE p.project_id = pr.id AND p.sha = n.sha AND NOT is_system_source(p.source)
                   ORDER BY p.id DESC LIMIT 50)
                 UNION ALL
                 (SELECT p.id FROM ci_pipelines p
                   WHERE p.project_id = pr.id AND p.ref = coalesce(pr.default_branch, 'main') AND NOT p.tag AND NOT is_system_source(p.source)
                   ORDER BY p.id DESC LIMIT 250)))"#,
        ids
    )
    .fetch_all(e)
    .await
}

/// The newest pipeline status for `sha`: an MR pipeline of `mr_id` or a branch
/// pipeline of that commit.
/// A merge request pipeline already ran (or runs) for this MR at this commit.
pub async fn has_mr_pipeline(e: impl PgExecutor<'_>, mr_id: i64, sha: &str) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM ci_pipelines WHERE merge_request_id = $1 AND sha = $2 AND source = 'merge_request_event') AS "x!""#,
        mr_id,
        sha
    )
    .fetch_one(e)
    .await
}

/// The pipelines that count for a merge request at `sha` (its own, or the
/// branch's), combined: every workflow's newest must pass.
pub async fn ci_for_merge_request(e: impl PgExecutor<'_>, project_id: i64, sha: &str, mr_id: i64) -> Result<Option<CommitCi>> {
    let pipelines = sqlx::query_as!(
        WorkflowPipeline,
        r#"SELECT DISTINCT ON (coalesce(workflow_file, '')) id, iid, workflow, merge_status_of(status, follow_ups_due) AS "status!"
             FROM ci_pipelines
            WHERE project_id = $1 AND sha = $2 AND (merge_request_id = $3 OR (merge_request_id IS NULL AND NOT tag)) AND NOT is_system_source(source)
            ORDER BY coalesce(workflow_file, ''), id DESC"#,
        project_id,
        sha,
        mr_id
    )
    .fetch_all(e)
    .await?;
    let Some(status) = combined_status(pipelines.iter().map(|p| p.status.as_str())) else { return Ok(None) };
    Ok(Some(CommitCi { status: status.to_owned(), pipelines: by_name(pipelines) }))
}

pub async fn set_pipeline_status(e: impl PgExecutor<'_>, id: i64, status: &str) -> Result<bool> {
    let n = sqlx::query!(
        "UPDATE ci_pipelines SET status = $2, updated_at = now(),
             started_at = CASE WHEN $2 = 'running' AND started_at IS NULL THEN now() ELSE started_at END,
             finished_at = CASE WHEN $2 IN ('success', 'failed', 'canceled', 'skipped') THEN now()
                                WHEN $2 IN ('running', 'pending', 'created', 'manual') THEN NULL ELSE finished_at END,
             ran_secs = ran_secs + CASE WHEN $2 = 'running' THEN 0 ELSE coalesce(EXTRACT(EPOCH FROM now() - running_since), 0) END,
             running_since = CASE WHEN $2 = 'running' THEN running_since END
         WHERE id = $1 AND status IS DISTINCT FROM $2",
        id,
        status
    )
    .execute(e)
    .await?
    .rows_affected();
    Ok(n > 0)
}

// ---------------------------------------------------------------- builds

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Build {
    pub id: i64,
    pub pipeline_id: i64,
    pub project_id: i64,
    pub name: String,
    /// Its depth in `needs`: the pipeline graph's column.
    pub depth: i32,
    pub status: String,
    #[serde(rename = "when")]
    pub when_: String,
    pub allow_failure: bool,
    /// The jobs it waits for (none: it starts at once).
    pub needs: Vec<String>,
    #[schema(value_type = Object)]
    pub spec: serde_json::Value,
    pub retry_max: i32,
    pub retry_when: Vec<String>,
    pub attempt: i32,
    pub retried: bool,
    pub tags: Vec<String>,
    pub timeout_secs: i32,
    pub user_id: Option<i64>,
    pub runner_id: Option<i64>,
    pub failure_reason: Option<String>,
    pub exit_code: Option<i32>,
    pub trace_size: i64,
    pub trace_archived: bool,
    pub created_at: DateTime<Utc>,
    pub queued_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub contacted_at: Option<DateTime<Utc>>,
    pub cancel_requested_at: Option<DateTime<Utc>>,
}

pub struct NewBuild<'a> {
    pub pipeline_id: i64,
    pub project_id: i64,
    pub name: &'a str,
    pub depth: i32,
    pub status: &'a str,
    pub when_: &'a str,
    pub allow_failure: bool,
    pub needs: &'a [String],
    pub spec: &'a serde_json::Value,
    pub retry_max: i32,
    pub retry_when: &'a [String],
    pub attempt: i32,
    pub tags: &'a [String],
    /// No image: only a host runner's shell executor runs it.
    pub host: bool,
    pub timeout_secs: i32,
    pub user_id: Option<i64>,
    pub resource_group: Option<&'a str>,
}

/// The job points to its spec's definition (`ci_job_definitions`), found or
/// added. Pipelines of a project are created one at a time (their iid's row
/// stays locked until they commit), so a definition one adds, the next finds.
/// Should another transaction add the same definition meanwhile, this
/// statement cannot see it (it began before that commit): the job then keeps
/// its spec in its own row, and the CI sweep moves it (`move_inline_specs`).
pub async fn insert_build(e: impl PgExecutor<'_>, b: NewBuild<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        "WITH k AS (SELECT ci_spec_checksum($9::jsonb) AS checksum),
              found AS (SELECT d.id FROM ci_job_definitions d, k WHERE d.project_id = $2 AND d.checksum = k.checksum),
              added AS (INSERT INTO ci_job_definitions (project_id, checksum, spec)
                        SELECT $2, k.checksum, $9::jsonb FROM k WHERE NOT EXISTS (SELECT 1 FROM found)
                        ON CONFLICT (project_id, checksum) DO NOTHING RETURNING id),
              def AS (SELECT (SELECT id FROM found UNION ALL SELECT id FROM added LIMIT 1) AS id)
         INSERT INTO ci_builds (pipeline_id, project_id, name, depth, status, when_, allow_failure, needs, spec,
                                definition_id, retry_max, retry_when, attempt, tags, timeout_secs, user_id, resource_group, host)
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, CASE WHEN def.id IS NULL THEN $9::jsonb END,
                def.id, $10, $11, $12, $13, $14, $15, $16, $17
           FROM def
         RETURNING id",
        b.pipeline_id,
        b.project_id,
        b.name,
        b.depth,
        b.status,
        b.when_,
        b.allow_failure,
        b.needs,
        b.spec,
        b.retry_max,
        b.retry_when,
        b.attempt,
        b.tags,
        b.timeout_secs,
        b.user_id,
        b.resource_group,
        b.host
    )
    .fetch_one(e)
    .await
}

/// Adds `spec` to `project_id`'s job definitions unless it is there, in a
/// statement of its own: one that adds several in a transaction could
/// deadlock with a pipeline adding the same ones in another order.
pub async fn add_job_definition(e: impl PgExecutor<'_>, project_id: i64, spec: &serde_json::Value) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_job_definitions (project_id, checksum, spec)
         VALUES ($1, ci_spec_checksum($2::jsonb), $2::jsonb)
         ON CONFLICT (project_id, checksum) DO NOTHING",
        project_id,
        spec
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Moves the spec of up to `limit` jobs made before job definitions to their
/// definition (a few seconds per thousand at most). Returns how many moved:
/// fewer than `limit` once none is left, or when other transactions hold
/// some (those are left for the next time, never waited for).
pub async fn move_inline_specs(pool: &sqlx::PgPool, limit: i64) -> Result<u64> {
    // a job for each distinct spec of the batch
    let ids = sqlx::query_scalar!(
        r#"SELECT DISTINCT ON (project_id, checksum) id AS "id!"
             FROM (SELECT id, project_id, ci_spec_checksum(spec) AS checksum
                     FROM ci_builds WHERE spec IS NOT NULL ORDER BY id LIMIT $1) b"#,
        limit
    )
    .fetch_all(pool)
    .await?;
    if ids.is_empty() {
        return Ok(0);
    }
    // its definition, a statement each (see add_job_definition), copied in SQL:
    // the checksum is of the stored jsonb, as the update below computes it
    for id in ids {
        sqlx::query!(
            "INSERT INTO ci_job_definitions (project_id, checksum, spec)
             SELECT project_id, ci_spec_checksum(spec), spec FROM ci_builds WHERE id = $1 AND spec IS NOT NULL
             ON CONFLICT (project_id, checksum) DO NOTHING",
            id
        )
        .execute(pool)
        .await?;
    }
    let moved = sqlx::query!(
        "UPDATE ci_builds b SET spec = NULL, definition_id = d.id
           FROM (SELECT id FROM ci_builds WHERE spec IS NOT NULL ORDER BY id LIMIT $1 FOR UPDATE SKIP LOCKED) batch,
                ci_job_definitions d
          WHERE b.id = batch.id AND d.project_id = b.project_id AND d.checksum = ci_spec_checksum(b.spec)",
        limit
    )
    .execute(pool)
    .await?;
    Ok(moved.rows_affected())
}

/// The job a live job token belongs to (one query: every trace update and
/// keep-alive asks).
pub async fn build_by_token(e: impl PgExecutor<'_>, hash: &[u8]) -> Result<Option<Build>> {
    sqlx::query_as!(
        Build,
        "SELECT b.id, b.pipeline_id, b.project_id, b.name, b.depth, b.status, b.when_, b.allow_failure, b.needs,
                coalesce(b.spec, (SELECT d.spec FROM ci_job_definitions d WHERE d.id = b.definition_id)) AS \"spec!\", b.retry_max,
                b.retry_when, b.attempt, b.retried, b.tags, b.timeout_secs, b.user_id, b.runner_id, b.failure_reason,
                b.exit_code, b.trace_size, b.trace_archived, b.created_at, b.queued_at, b.started_at, b.finished_at, b.contacted_at,
                b.cancel_requested_at
           FROM ci_job_tokens t JOIN ci_builds b ON b.id = t.build_id
          WHERE t.token_hash = $1 AND t.expires_at > now()",
        hash
    )
    .fetch_optional(e)
    .await
}

pub async fn build(e: impl PgExecutor<'_>, id: i64) -> Result<Option<Build>> {
    sqlx::query_as!(
        Build,
        "SELECT id, pipeline_id, project_id, name, depth, status, when_, allow_failure, needs,
                coalesce(spec, (SELECT d.spec FROM ci_job_definitions d WHERE d.id = ci_builds.definition_id)) AS \"spec!\", retry_max,
                    retry_when, attempt, retried, tags, timeout_secs, user_id, runner_id, failure_reason,
                    exit_code, trace_size, trace_archived, created_at, queued_at, started_at, finished_at, contacted_at,
                    cancel_requested_at
             FROM ci_builds WHERE id = $1",
        id
    )
    .fetch_optional(e)
    .await
}

/// The jobs `user_id` started that hold or wait for a runner or a resource
/// group (to cancel when the account is blocked): not the manual or delayed
/// ones nobody started, which only someone else can run now.
pub async fn live_builds_of(e: impl PgExecutor<'_>, user_id: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM ci_builds
          WHERE user_id = $1 AND status IN ('waiting_for_resource', 'preparing', 'pending', 'running') ORDER BY id",
        user_id
    )
    .fetch_all(e)
    .await
}

/// The build row, locked for this transaction (state changes, trace appends).
pub async fn build_for_update(c: &mut PgConnection, id: i64) -> Result<Option<Build>> {
    sqlx::query_as!(
        Build,
        "SELECT id, pipeline_id, project_id, name, depth, status, when_, allow_failure, needs,
                coalesce(spec, (SELECT d.spec FROM ci_job_definitions d WHERE d.id = ci_builds.definition_id)) AS \"spec!\", retry_max,
                    retry_when, attempt, retried, tags, timeout_secs, user_id, runner_id, failure_reason,
                    exit_code, trace_size, trace_archived, created_at, queued_at, started_at, finished_at, contacted_at,
                    cancel_requested_at
             FROM ci_builds WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(c)
    .await
}

/// The ids of every attempt of job `name` in a pipeline, newest first.
pub async fn attempt_ids(e: impl PgExecutor<'_>, pipeline_id: i64, name: &str) -> Result<Vec<i64>> {
    sqlx::query_scalar!("SELECT id FROM ci_builds WHERE pipeline_id = $1 AND name = $2 ORDER BY id DESC", pipeline_id, name)
        .fetch_all(e)
        .await
}

/// Every attempt of every job, oldest first.
pub async fn builds_of_pipeline(e: impl PgExecutor<'_>, pipeline_id: i64) -> Result<Vec<Build>> {
    sqlx::query_as!(
        Build,
        "SELECT id, pipeline_id, project_id, name, depth, status, when_, allow_failure, needs,
                coalesce(spec, (SELECT d.spec FROM ci_job_definitions d WHERE d.id = ci_builds.definition_id)) AS \"spec!\", retry_max,
                    retry_when, attempt, retried, tags, timeout_secs, user_id, runner_id, failure_reason,
                    exit_code, trace_size, trace_archived, created_at, queued_at, started_at, finished_at, contacted_at,
                    cancel_requested_at
             FROM ci_builds WHERE pipeline_id = $1 ORDER BY depth, name, id",
        pipeline_id
    )
    .fetch_all(e)
    .await
}

/// Latest attempts of the jobs of several pipelines (list pages), in one query.
pub async fn live_builds_of_pipelines(e: impl PgExecutor<'_>, pipeline_ids: &[i64]) -> Result<Vec<Build>> {
    sqlx::query_as!(
        Build,
        "SELECT id, pipeline_id, project_id, name, depth, status, when_, allow_failure, needs,
                coalesce(spec, (SELECT d.spec FROM ci_job_definitions d WHERE d.id = ci_builds.definition_id)) AS \"spec!\", retry_max,
                retry_when, attempt, retried, tags, timeout_secs, user_id, runner_id, failure_reason,
                exit_code, trace_size, trace_archived, created_at, queued_at, started_at, finished_at, contacted_at,
                cancel_requested_at
         FROM ci_builds WHERE pipeline_id = ANY ($1) AND NOT retried ORDER BY pipeline_id, depth, name, id",
        pipeline_ids
    )
    .fetch_all(e)
    .await
}

pub async fn lock_pipeline_builds(c: &mut PgConnection, pipeline_id: i64) -> Result<Vec<Build>> {
    sqlx::query_as!(
        Build,
        "SELECT id, pipeline_id, project_id, name, depth, status, when_, allow_failure, needs,
                coalesce(spec, (SELECT d.spec FROM ci_job_definitions d WHERE d.id = ci_builds.definition_id)) AS \"spec!\", retry_max,
                    retry_when, attempt, retried, tags, timeout_secs, user_id, runner_id, failure_reason,
                    exit_code, trace_size, trace_archived, created_at, queued_at, started_at, finished_at, contacted_at,
                    cancel_requested_at
             FROM ci_builds WHERE pipeline_id = $1 AND NOT retried ORDER BY depth, name, id FOR UPDATE",
        pipeline_id
    )
    .fetch_all(c)
    .await
}

pub async fn set_build_status(e: impl PgExecutor<'_>, id: i64, status: &str, failure_reason: Option<&str>) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_builds SET status = $2, updated_at = now(),
             failure_reason = coalesce($3, failure_reason),
             queued_at = CASE WHEN $2 = 'pending' THEN now() ELSE queued_at END,
             finished_at = CASE WHEN $2 IN ('success', 'failed', 'canceled', 'skipped') THEN now() ELSE finished_at END
         WHERE id = $1",
        id,
        status,
        failure_reason
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Finish a job only if it is still running; false when another path
/// (runner update, stuck-job sweep) already finished it.
pub async fn finish_running(
    e: impl PgExecutor<'_>,
    id: i64,
    status: &str,
    failure_reason: Option<&str>,
    exit_code: Option<i32>,
) -> Result<bool> {
    let n = sqlx::query!(
        "UPDATE ci_builds SET status = $2, failure_reason = $3, exit_code = $4, finished_at = now(), updated_at = now(),
             contacted_at = now()
         WHERE id = $1 AND status IN ('running', 'canceling')",
        id,
        status,
        failure_reason,
        exit_code
    )
    .execute(e)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Most phases kept per job: a step is a phase, and a job has at most a few
/// hundred steps.
pub const MAX_PHASES: i32 = 500;

/// A phase of a running job started (`phase`: the protocol's, with `at` in
/// Unix milliseconds); also counts as contact. One the job has already (sent
/// again after a reconnect) is kept once.
pub async fn add_build_phase(e: impl PgExecutor<'_>, id: i64, phase: &serde_json::Value) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_builds SET contacted_at = now(),
                phases = CASE WHEN jsonb_array_length(coalesce(phases, '[]')) < $3
                                   AND NOT coalesce(phases, '[]') @> jsonb_build_array($2::jsonb)
                              THEN coalesce(phases, '[]') || jsonb_build_array($2::jsonb) ELSE phases END
          WHERE id = $1",
        id,
        phase,
        MAX_PHASES
    )
    .execute(e)
    .await?;
    Ok(())
}

/// The phases a Forgust runner reported for a job (see `add_build_phase`).
pub async fn build_phases(e: impl PgExecutor<'_>, id: i64) -> Result<Option<serde_json::Value>> {
    Ok(sqlx::query_scalar!("SELECT phases FROM ci_builds WHERE id = $1", id).fetch_optional(e).await?.flatten())
}

/// Put a workflow's pipeline in its `concurrency` group.
pub async fn set_concurrency_group(e: impl PgExecutor<'_>, pipeline_id: i64, group: &str) -> Result<()> {
    sqlx::query!("UPDATE ci_pipelines SET concurrency_group = $2 WHERE id = $1", pipeline_id, group).execute(e).await?;
    Ok(())
}

/// The `concurrency` group of a pipeline, if it has one.
pub async fn concurrency_group(e: impl PgExecutor<'_>, pipeline_id: i64) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!("SELECT concurrency_group FROM ci_pipelines WHERE id = $1", pipeline_id).fetch_optional(e).await?.flatten())
}

/// An unfinished pipeline of a `concurrency` group.
pub struct GroupPipeline {
    pub id: i64,
    pub status: String,
    /// It waits for the group (not started).
    pub waits: bool,
}

/// The unfinished pipelines of a project's `concurrency` group but `except`,
/// oldest first.
pub async fn group_pipelines(e: impl PgExecutor<'_>, project_id: i64, group: &str, except: i64) -> Result<Vec<GroupPipeline>> {
    sqlx::query_as!(
        GroupPipeline,
        r#"SELECT id, status, concurrency_waits AS waits FROM ci_pipelines
          WHERE project_id = $1 AND concurrency_group = $2 AND id <> $3
            AND status NOT IN ('success', 'failed', 'canceled', 'skipped')
          ORDER BY id"#,
        project_id,
        group,
        except
    )
    .fetch_all(e)
    .await
}

/// A pipeline waits for its `concurrency` group (`waits`), or no longer:
/// its status says so too.
pub async fn set_group_wait(e: impl PgExecutor<'_>, pipeline_id: i64, waits: bool) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_pipelines SET concurrency_waits = $2,
             status = CASE WHEN $2 THEN 'waiting_for_resource' ELSE 'created' END
          WHERE id = $1",
        pipeline_id,
        waits
    )
    .execute(e)
    .await?;
    Ok(())
}

/// A pipeline no longer waits for its `concurrency` group: it's being
/// canceled, its status left for `process` to set.
pub async fn stop_waiting(e: impl PgExecutor<'_>, pipeline_id: i64) -> Result<()> {
    sqlx::query!("UPDATE ci_pipelines SET concurrency_waits = false WHERE id = $1 AND concurrency_waits", pipeline_id).execute(e).await?;
    Ok(())
}

/// A manual or delayed job played while its pipeline waits for its
/// `concurrency` group: it runs once the pipeline's turn comes.
pub async fn play_later(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("UPDATE ci_builds SET status = 'created', when_ = 'on_success', scheduled_at = NULL WHERE id = $1", id).execute(e).await?;
    Ok(())
}

/// Whether a pipeline waits for its `concurrency` group.
pub async fn group_waits(e: impl PgExecutor<'_>, pipeline_id: i64) -> Result<bool> {
    Ok(sqlx::query_scalar!("SELECT concurrency_waits FROM ci_pipelines WHERE id = $1", pipeline_id)
        .fetch_optional(e)
        .await?
        .unwrap_or(false))
}

/// Keep a workflow job's outputs (an object of strings).
pub async fn set_build_outputs(e: impl PgExecutor<'_>, id: i64, outputs: &serde_json::Value) -> Result<()> {
    sqlx::query!("UPDATE ci_builds SET outputs = $2 WHERE id = $1", id, outputs).execute(e).await?;
    Ok(())
}

/// The outputs of a pipeline's jobs that reported some, by job id.
pub async fn pipeline_outputs(e: impl PgExecutor<'_>, pipeline_id: i64) -> Result<Vec<(i64, serde_json::Value)>> {
    Ok(sqlx::query!(r#"SELECT id, outputs AS "outputs!" FROM ci_builds WHERE pipeline_id = $1 AND outputs IS NOT NULL"#, pipeline_id)
        .fetch_all(e)
        .await?
        .into_iter()
        .map(|r| (r.id, r.outputs))
        .collect())
}

pub async fn touch_build(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("UPDATE ci_builds SET contacted_at = now() WHERE id = $1", id).execute(e).await?;
    Ok(())
}

pub async fn request_cancel(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_builds SET status = 'canceling', cancel_requested_at = now(), updated_at = now() WHERE id = $1 AND status = 'running'",
        id
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn set_build_timeout(e: impl PgExecutor<'_>, id: i64, secs: i32) -> Result<()> {
    sqlx::query!("UPDATE ci_builds SET timeout_secs = $2 WHERE id = $1", id, secs).execute(e).await?;
    Ok(())
}

/// Finished jobs whose log is still in chunks (archiving failed or pending).
pub async fn unarchived_finished(e: impl PgExecutor<'_>, limit: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM ci_builds WHERE NOT trace_archived AND status IN ('success', 'failed', 'canceled')
           AND finished_at < now() - interval '30 seconds'
         ORDER BY finished_at LIMIT $1",
        limit
    )
    .fetch_all(e)
    .await
}

pub async fn set_allow_failure(e: impl PgExecutor<'_>, id: i64, allow: bool) -> Result<()> {
    sqlx::query!("UPDATE ci_builds SET allow_failure = $2 WHERE id = $1", id, allow).execute(e).await?;
    Ok(())
}

pub async fn set_build_user(e: impl PgExecutor<'_>, id: i64, user_id: i64) -> Result<()> {
    sqlx::query!("UPDATE ci_builds SET user_id = $2 WHERE id = $1", id, user_id).execute(e).await?;
    Ok(())
}

/// Mark a job replaced by a newer attempt; its coverage report stops counting in its pipeline's.
pub async fn mark_retried(conn: &mut PgConnection, id: i64) -> Result<()> {
    let r = sqlx::query!(
        r#"UPDATE ci_builds SET retried = true WHERE id = $1
           RETURNING pipeline_id, EXISTS (SELECT 1 FROM ci_build_coverage_reports c WHERE c.build_id = $1) AS "reported!""#,
        id
    )
    .fetch_one(&mut *conn)
    .await?;
    if r.reported {
        crate::analytics_ci::refresh_pipeline_coverage(&mut *conn, r.pipeline_id).await?;
    }
    Ok(())
}

/// Jobs whose runner went silent: running past their timeout plus grace, or
/// not heard from for `silence` seconds.
pub async fn stale_running(e: impl PgExecutor<'_>, silence_secs: f64, grace_secs: i32) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM ci_builds WHERE status IN ('running', 'canceling') AND runner_id IS NOT NULL
           AND (coalesce(contacted_at, started_at) < now() - make_interval(secs => $1)
                OR started_at < now() - make_interval(secs => timeout_secs + $2))",
        silence_secs,
        grace_secs
    )
    .fetch_all(e)
    .await
}

/// A claimed job the runner gave back (refused, or never answered): pending
/// again, for any runner, and its pipeline's time too if it went on with this
/// job ([`claim`]). False when it no longer runs (canceled meanwhile).
pub async fn requeue(c: &mut PgConnection, build_id: i64) -> Result<bool> {
    let given_back = sqlx::query!(
        "UPDATE ci_builds b SET status = 'pending', runner_id = NULL, started_at = NULL,
             contacted_at = NULL, updated_at = now()
         FROM ci_builds taken
         WHERE b.id = $1 AND b.status = 'running' AND taken.id = b.id
         RETURNING b.pipeline_id, taken.started_at",
        build_id
    )
    .fetch_optional(&mut *c)
    .await?;
    let Some(job) = given_back else { return Ok(false) };
    sqlx::query!(
        "UPDATE ci_pipelines SET running_since = (SELECT min(started_at) FROM ci_builds
                                                   WHERE pipeline_id = $1 AND status IN ('running', 'canceling'))
         WHERE id = $1 AND running_since = $2",
        job.pipeline_id,
        job.started_at
    )
    .execute(&mut *c)
    .await?;
    expire_build_tokens(&mut *c, build_id).await?;
    enqueue(&mut *c, build_id).await?;
    Ok(true)
}

/// The runner is alive: so are the jobs it runs (for the stale-job sweep). One
/// being written to is left for the next time: the runner's connection, which
/// hands out its jobs, would wait for it.
pub async fn touch_runner_builds(e: impl PgExecutor<'_>, runner_id: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_builds SET contacted_at = now()
         WHERE id IN (SELECT id FROM ci_builds WHERE runner_id = $1 AND status IN ('running', 'canceling')
                      FOR NO KEY UPDATE SKIP LOCKED)",
        runner_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Jobs of the runner a user asked to cancel.
pub async fn canceling_of_runner(e: impl PgExecutor<'_>, runner_id: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!("SELECT id FROM ci_builds WHERE runner_id = $1 AND status = 'canceling'", runner_id).fetch_all(e).await
}

/// Jobs of the runner not heard from since `since` (it disconnected then and
/// did not resume them).
pub async fn silent_runner_builds(e: impl PgExecutor<'_>, runner_id: i64, since: DateTime<Utc>) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM ci_builds WHERE runner_id = $1 AND status IN ('running', 'canceling')
           AND coalesce(contacted_at, started_at) <= $2",
        runner_id,
        since
    )
    .fetch_all(e)
    .await
}

// ---------------------------------------------------------------- pending queue

pub async fn enqueue(e: impl PgExecutor<'_>, build_id: i64) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_pending_jobs (build_id, project_id, tags, protected, traversal_ids, instance_runners_enabled, instance_only, host)
         SELECT b.id, b.project_id, b.tags, pl.protected, n.traversal_ids, coalesce(s.instance_runners_enabled, true) OR is_system_source(pl.source),
                is_system_source(pl.source), b.host
         FROM ci_builds b JOIN ci_pipelines pl ON pl.id = b.pipeline_id JOIN projects p ON p.id = b.project_id
         JOIN namespaces n ON n.id = p.namespace_id LEFT JOIN ci_project_settings s ON s.project_id = p.id
         WHERE b.id = $1
         ON CONFLICT (build_id) DO NOTHING",
        build_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Take a job whose row the caller holds off the queue. Never waits: a runner
/// that is taking it has its place there, and waits for the job's row; it
/// drops that place itself once it sees the job is no longer pending ([`claim`]).
pub async fn dequeue(e: impl PgExecutor<'_>, build_id: i64) -> Result<()> {
    sqlx::query!(
        "DELETE FROM ci_pending_jobs
         WHERE build_id IN (SELECT build_id FROM ci_pending_jobs WHERE build_id = $1 FOR UPDATE SKIP LOCKED)",
        build_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Claim the oldest pending job this runner may run (ADR-0014): scope by
/// runner kind, protected refs, tags (a job's tags must all be on the
/// runner; untagged jobs need `run_untagged`), and what it has a free slot
/// for: a job with an image (`image`), one without, for a host executor
/// (`host`); [`runners_in_scope`] restates the scope, keep it in step.
/// Marks it running, and its pipeline's time goes on if it had stopped. A
/// blocked user's jobs are canceled when they are blocked; one that slipped
/// past that is handed to no runner, with its variables and tokens. A job
/// canceled meanwhile ([`dequeue`]) leaves the queue, and the next one is taken:
/// commit on None too.
pub async fn claim(c: &mut PgConnection, r: &Runner, image: bool, host: bool) -> Result<Option<Build>> {
    let id = loop {
        let Some(id) = next_pending(&mut *c, r, image, host).await? else { return Ok(None) };
        sqlx::query!("DELETE FROM ci_pending_jobs WHERE build_id = $1", id).execute(&mut *c).await?;
        let started = sqlx::query!(
            "UPDATE ci_builds SET status = 'running', runner_id = $2, started_at = now(), contacted_at = now(), updated_at = now()
             WHERE id = $1 AND status = 'pending'",
            id,
            r.id
        )
        .execute(&mut *c)
        .await?;
        if started.rows_affected() == 1 {
            break id;
        }
    };
    let build = build_for_update(&mut *c, id).await?;
    if let Some(b) = &build {
        sqlx::query!("UPDATE ci_pipelines SET running_since = $2 WHERE id = $1 AND running_since IS NULL", b.pipeline_id, b.started_at)
            .execute(&mut *c)
            .await?;
    }
    Ok(build)
}

/// The oldest job of the queue [`claim`] may take, its place there locked.
async fn next_pending(e: impl PgExecutor<'_>, r: &Runner, image: bool, host: bool) -> Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT q.build_id FROM ci_pending_jobs q
         WHERE CASE $1
                 WHEN 'instance' THEN q.instance_runners_enabled
                 WHEN 'group' THEN $2::bigint = ANY (q.traversal_ids) AND NOT q.instance_only
                 ELSE q.project_id = $3::bigint AND NOT q.instance_only
               END
           AND (NOT $4 OR q.protected)
           AND q.tags <@ $5
           AND ($6 OR cardinality(q.tags) > 0)
           AND CASE WHEN q.host THEN $7::boolean ELSE $8::boolean END
           AND NOT EXISTS (SELECT 1 FROM ci_builds b JOIN users u ON u.id = b.user_id
                            WHERE b.id = q.build_id AND u.state <> 'active')
         ORDER BY q.build_id
         LIMIT 1
         FOR UPDATE SKIP LOCKED",
        r.kind,
        r.group_id,
        r.project_id,
        r.protected_only,
        &r.tags,
        r.run_untagged,
        host,
        image
    )
    .fetch_optional(e)
    .await
}

/// Whether a Forgust runner other than `runner_id` could take `build_id`,
/// connected or not: the caches that job saves are worth keeping on the
/// server only then. A runner that never said what executors it has may
/// run images, not a job without one ([`runners_in_scope`]'s rules).
pub async fn other_runner_could_take(e: impl PgExecutor<'_>, build_id: i64, runner_id: i64) -> Result<bool> {
    let (job, runners) = runners_in_scope(e, build_id).await?;
    Ok(runners.iter().any(|r| r.id != runner_id && !r.paused && r.has_tags(&job.tags) && r.runs(job.host).unwrap_or(!job.host)))
}

/// What a job asks of a runner: its tags, and whether it has no image.
#[derive(Debug, Clone, Default)]
pub struct JobNeeds {
    pub tags: Vec<String>,
    pub host: bool,
}

/// A Forgust runner in the scope of a job, whatever its tags.
#[derive(Debug, Clone)]
pub struct ScopedRunner {
    pub id: i64,
    pub paused: bool,
    pub tags: Vec<String>,
    pub run_untagged: bool,
    /// Whether it has an executor that runs images, and a host's (shell)
    /// one, as it last said: None before it connected.
    pub runs_images: Option<bool>,
    pub runs_host: Option<bool>,
}

impl ScopedRunner {
    /// Whether it carries every one of `tags` (none: it takes untagged jobs).
    pub fn has_tags(&self, tags: &[String]) -> bool {
        tags.iter().all(|t| self.tags.contains(t)) && (self.run_untagged || !tags.is_empty())
    }

    /// Whether it runs a job without an image (`host`), or one with an
    /// image; None while it never said.
    pub fn runs(&self, host: bool) -> Option<bool> {
        if host { self.runs_host } else { self.runs_images }
    }
}

/// The job `build_id` asks for, and the Forgust runners that may take it
/// by their scope and its protected ref, as [`claim`] has them: tags and
/// executors are [`ScopedRunner`]'s to weigh. Keep the scope in step with
/// [`claim`] and [`enqueue`].
pub async fn runners_in_scope(e: impl PgExecutor<'_>, build_id: i64) -> Result<(JobNeeds, Vec<ScopedRunner>)> {
    let rows = sqlx::query!(
        r#"SELECT b.tags AS job_tags, b.host AS job_host, r.id AS "id?", r.paused AS "paused?", r.tags AS "tags?",
                  r.run_untagged AS "run_untagged?",
                  jsonb_path_exists(m.executors, '$[*] ? (@.kind != "host")') AS "runs_images?",
                  m.executors @> '[{"kind": "host"}]' AS "runs_host?"
           FROM ci_builds b JOIN ci_pipelines pl ON pl.id = b.pipeline_id JOIN projects p ON p.id = b.project_id
           JOIN namespaces n ON n.id = p.namespace_id LEFT JOIN ci_project_settings s ON s.project_id = p.id
           LEFT JOIN ci_runners r ON r.public_key IS NOT NULL
             AND CASE r.kind
                   WHEN 'instance' THEN coalesce(s.instance_runners_enabled, true) OR is_system_source(pl.source)
                   WHEN 'group' THEN r.group_id = ANY (n.traversal_ids) AND NOT is_system_source(pl.source)
                   ELSE r.project_id = b.project_id AND NOT is_system_source(pl.source)
                 END
             AND (NOT r.protected_only OR pl.protected)
           LEFT JOIN ci_runner_machines m ON m.runner_id = r.id
           WHERE b.id = $1"#,
        build_id
    )
    .fetch_all(e)
    .await?;
    let job = rows.first().map(|r| JobNeeds { tags: r.job_tags.clone(), host: r.job_host }).unwrap_or_default();
    let runners = rows
        .into_iter()
        .filter_map(|r| {
            Some(ScopedRunner {
                id: r.id?,
                paused: r.paused?,
                tags: r.tags?,
                run_untagged: r.run_untagged?,
                runs_images: r.runs_images,
                runs_host: r.runs_host,
            })
        })
        .collect();
    Ok((job, runners))
}

// ---------------------------------------------------------------- traces

pub enum Append {
    /// New total size.
    Ok(i64),
    /// The offset did not match: the current size.
    RangeMismatch(i64),
}

/// Append bytes at `offset` (must equal the current size) to a locked build:
/// new rows, never a rewrite of the ones there.
pub async fn append_trace(c: &mut PgConnection, build: &Build, offset: i64, data: &[u8]) -> Result<Append> {
    if offset != build.trace_size {
        return Ok(Append::RangeMismatch(build.trace_size));
    }
    let mut pos = offset;
    for part in data.chunks(TRACE_CHUNK as usize) {
        sqlx::query!("INSERT INTO ci_job_trace_chunks (build_id, byte_offset, data) VALUES ($1, $2, $3)", build.id, pos, part)
            .execute(&mut *c)
            .await?;
        pos += part.len() as i64;
    }
    sqlx::query!("UPDATE ci_builds SET trace_size = $2, contacted_at = now() WHERE id = $1", build.id, pos).execute(&mut *c).await?;
    Ok(Append::Ok(pos))
}

/// At most `max` live log bytes from `offset` (chunks still in Postgres): only
/// the rows that hold them are read. A row holds at most `TRACE_CHUNK` bytes,
/// so the one `offset` falls in starts less than that before it.
pub async fn read_trace(e: impl PgExecutor<'_>, build_id: i64, offset: i64, max: i64) -> Result<Vec<u8>> {
    let offset = offset.max(0);
    let end = offset.saturating_add(max.max(0));
    let rows = sqlx::query!(
        "SELECT byte_offset, data FROM ci_job_trace_chunks
          WHERE build_id = $1 AND byte_offset > $2 AND byte_offset < $3
          ORDER BY byte_offset",
        build_id,
        offset - TRACE_CHUNK,
        end
    )
    .fetch_all(e)
    .await?;
    // sized by the bytes already fetched, never by `max`: a whole-log read passes
    // i64::MAX, and the rows hold at most a chunk more on each side of the range
    let mut out = Vec::with_capacity(rows.iter().map(|r| r.data.len()).sum());
    for r in rows {
        // the part of this row's bytes inside [offset, end)
        let len = r.data.len() as i64;
        let from = (offset - r.byte_offset).clamp(0, len) as usize;
        let to = (end - r.byte_offset).clamp(0, len) as usize;
        out.extend_from_slice(&r.data[from..to]);
    }
    Ok(out)
}

pub async fn mark_trace_archived(c: &mut PgConnection, build_id: i64) -> Result<()> {
    sqlx::query!("UPDATE ci_builds SET trace_archived = true WHERE id = $1", build_id).execute(&mut *c).await?;
    sqlx::query!("DELETE FROM ci_job_trace_chunks WHERE build_id = $1", build_id).execute(&mut *c).await?;
    Ok(())
}

// ---------------------------------------------------------------- artifacts

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Artifact {
    pub id: i64,
    pub build_id: i64,
    pub project_id: i64,
    pub file_type: String,
    pub file_format: String,
    pub filename: String,
    pub size: i64,
    #[serde(skip)]
    pub blob_key: String,
    pub expire_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

pub struct NewArtifact<'a> {
    pub build_id: i64,
    pub project_id: i64,
    pub file_type: &'a str,
    pub file_format: &'a str,
    pub filename: &'a str,
    pub size: i64,
    pub blob_key: &'a str,
    pub expire_at: Option<DateTime<Utc>>,
}

/// Insert or replace (a retried upload of the same type); returns the blob key
/// it replaced, for deletion.
pub async fn upsert_artifact(c: &mut PgConnection, a: NewArtifact<'_>) -> Result<Option<String>> {
    let old = sqlx::query_scalar!("SELECT blob_key FROM ci_job_artifacts WHERE build_id = $1 AND file_type = $2", a.build_id, a.file_type)
        .fetch_optional(&mut *c)
        .await?;
    sqlx::query!(
        "INSERT INTO ci_job_artifacts (build_id, project_id, file_type, file_format, filename, size, blob_key, expire_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (build_id, file_type) DO UPDATE SET file_format = $4, filename = $5, size = $6, blob_key = $7, expire_at = $8,
             created_at = now()",
        a.build_id,
        a.project_id,
        a.file_type,
        a.file_format,
        a.filename,
        a.size,
        a.blob_key,
        a.expire_at
    )
    .execute(&mut *c)
    .await?;
    Ok(old.filter(|k| k != a.blob_key))
}

/// Bytes of artifacts a project keeps (every type, expired ones not yet removed included).
pub async fn artifact_bytes(e: impl PgExecutor<'_>, project_id: i64) -> Result<i64> {
    Ok(sqlx::query_scalar!("SELECT COALESCE(sum(size), 0)::bigint FROM ci_job_artifacts WHERE project_id = $1", project_id)
        .fetch_one(e)
        .await?
        .unwrap_or(0))
}

pub async fn artifacts_of_build(e: impl PgExecutor<'_>, build_id: i64) -> Result<Vec<Artifact>> {
    sqlx::query_as!(
        Artifact,
        "SELECT id, build_id, project_id, file_type, file_format, filename, size, blob_key, expire_at, created_at
         FROM ci_job_artifacts WHERE build_id = $1 ORDER BY id",
        build_id
    )
    .fetch_all(e)
    .await
}

pub async fn artifact(e: impl PgExecutor<'_>, build_id: i64, file_type: &str) -> Result<Option<Artifact>> {
    sqlx::query_as!(
        Artifact,
        "SELECT id, build_id, project_id, file_type, file_format, filename, size, blob_key, expire_at, created_at
         FROM ci_job_artifacts WHERE build_id = $1 AND file_type = $2 AND (expire_at IS NULL OR expire_at > now())",
        build_id,
        file_type
    )
    .fetch_optional(e)
    .await
}

/// Up to `limit` expired artifacts (rows deleted; the caller removes the blobs).
pub async fn take_expired_artifacts(e: impl PgExecutor<'_>, limit: i64) -> Result<Vec<String>> {
    sqlx::query_scalar!(
        "DELETE FROM ci_job_artifacts WHERE id IN (
             SELECT id FROM ci_job_artifacts WHERE expire_at < now() ORDER BY expire_at LIMIT $1 FOR UPDATE SKIP LOCKED)
         RETURNING blob_key",
        limit
    )
    .fetch_all(e)
    .await
}

// ---------------------------------------------------------------- schedules

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Schedule {
    pub id: i64,
    pub project_id: i64,
    pub description: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub cron: String,
    pub cron_timezone: String,
    pub active: bool,
    pub owner_id: Option<i64>,
    pub owner_username: Option<String>,
    #[serde(skip)]
    pub variables_enc: Option<String>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_pipeline_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    /// The workflow file that declares it (`on: schedule` on the default
    /// branch), kept in step with it; None for one made here.
    pub workflow_file: Option<String>,
    /// The workflow file one made here runs; None: every one that runs by hand.
    pub workflow: Option<String>,
}

pub struct ScheduleInput<'a> {
    pub description: &'a str,
    pub git_ref: &'a str,
    pub cron: &'a str,
    pub cron_timezone: &'a str,
    pub active: bool,
    pub variables_enc: Option<&'a str>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub workflow: Option<&'a str>,
}

pub async fn schedules(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<Schedule>> {
    sqlx::query_as!(
        Schedule,
        r#"SELECT s.id, s.project_id, s.description, s.ref AS git_ref, s.cron, s.cron_timezone, s.active, s.owner_id,
                  u.username AS "owner_username?", s.variables_enc, s.next_run_at, s.last_pipeline_id, s.created_at,
                  s.workflow_file, s.workflow
           FROM ci_pipeline_schedules s LEFT JOIN users u ON u.id = s.owner_id
           WHERE s.project_id = $1 ORDER BY s.id"#,
        project_id
    )
    .fetch_all(e)
    .await
}

/// The descriptions of a project's active schedules whose last run failed, in one query: a run
/// is a pipeline for each of its workflows, `last_pipeline_id` the first of them.
pub async fn failed_schedules(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"SELECT s.description FROM ci_pipeline_schedules s
           WHERE s.project_id = $1 AND s.active
             AND EXISTS (SELECT 1 FROM ci_pipelines p WHERE p.schedule_id = s.id AND p.id >= s.last_pipeline_id AND p.status = 'failed')
           ORDER BY s.id"#,
        project_id
    )
    .fetch_all(e)
    .await
}

/// A pipeline of the last run a schedule had on a day, and all that ran that day ([`schedule_days`]).
pub struct DayRun {
    pub schedule_id: i64,
    /// Which of the days asked about, from 1.
    pub day: i32,
    pub id: i64,
    pub iid: i64,
    pub status: String,
    pub created_at: DateTime<Utc>,
    /// How many times it ran that day, and how many of these failed.
    pub runs: i64,
    pub failed: i64,
}

/// What a project's schedules did on each of the days that start at `days` (the last one goes on to
/// now). A run makes a pipeline for each workflow, at once and in the order of their files: one whose
/// file does not come after the last one's, or made minutes later, starts another run. It is of the day
/// its first pipeline is, and failed when one of them did. Each day tells the pipelines of its last.
pub async fn schedule_days(e: impl PgExecutor<'_>, project_id: i64, days: &[DateTime<Utc>]) -> Result<Vec<DayRun>> {
    sqlx::query_as!(
        DayRun,
        r#"WITH pipelines AS (
             SELECT schedule_id, id, iid, status, created_at,
                    coalesce(workflow_file, '') COLLATE "C" <= lag(coalesce(workflow_file, '')) OVER w
                      OR created_at > lag(created_at) OVER w + interval '2 minutes' AS starts
               FROM ci_pipelines
              WHERE project_id = $1 AND schedule_id IS NOT NULL AND created_at >= ($2::timestamptz[])[1] - interval '2 minutes'
             WINDOW w AS (PARTITION BY schedule_id ORDER BY id)
           ), numbered AS (
             SELECT *, count(*) FILTER (WHERE starts) OVER (PARTITION BY schedule_id ORDER BY id) AS run FROM pipelines
           ), runs AS (
             SELECT schedule_id, run, width_bucket(min(created_at), $2::timestamptz[]) AS day, bool_or(status = 'failed') AS failed
               FROM numbered GROUP BY schedule_id, run
           ), days AS (
             SELECT schedule_id, day, max(run) AS run, count(*) AS runs, count(*) FILTER (WHERE failed) AS failed
               FROM runs WHERE day > 0 GROUP BY schedule_id, day
           )
           SELECT schedule_id AS "schedule_id!", d.day AS "day!", p.id AS "id!", p.iid AS "iid!", p.status AS "status!",
                  p.created_at AS "created_at!", d.runs AS "runs!", d.failed AS "failed!"
             FROM days d JOIN numbered p USING (schedule_id, run)
            ORDER BY schedule_id, p.id"#,
        project_id,
        days
    )
    .fetch_all(e)
    .await
}

/// A pipeline of a schedule's last run ([`last_schedule_runs`]).
pub struct LastRun {
    pub schedule_id: i64,
    pub id: i64,
    pub iid: i64,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

/// The last run of each of a project's schedules, however old: a pipeline for each of its workflows.
pub async fn last_schedule_runs(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<LastRun>> {
    sqlx::query_as!(
        LastRun,
        r#"SELECT s.id AS schedule_id, p.id, p.iid, p.status, p.created_at
             FROM ci_pipeline_schedules s
             JOIN ci_pipelines p ON p.schedule_id = s.id AND p.id >= s.last_pipeline_id
            WHERE s.project_id = $1
            ORDER BY s.id, p.id"#,
        project_id
    )
    .fetch_all(e)
    .await
}

/// A schedule that fails ([`failing_schedules`]).
pub struct FailingSchedule {
    pub schedule_id: i64,
    /// The last pipeline that failed, and how many did since one last passed.
    pub pipeline_id: i64,
    pub pipeline_iid: i64,
    pub times: i64,
}

/// A project's schedules that fail: how many times in a row, by the pipelines that ended (canceled
/// ones say nothing), of the workflow of its last run that fails for longest. Told by the 1000
/// newest of each: one that never passed is not read from its first day.
pub async fn failing_schedules(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<FailingSchedule>> {
    sqlx::query_as!(
        FailingSchedule,
        r#"WITH recent AS (
             SELECT s.id AS schedule_id, p.id, p.iid, p.status, coalesce(p.workflow_file, '') AS file, p.id >= s.last_pipeline_id AS latest
               FROM ci_pipeline_schedules s
              CROSS JOIN LATERAL (SELECT * FROM ci_pipelines p WHERE p.schedule_id = s.id ORDER BY p.id DESC LIMIT 1000) p
              WHERE s.project_id = $1
           ), workflows AS (
             SELECT schedule_id, file, coalesce(max(id) FILTER (WHERE status = 'success'), 0) AS passed
               FROM recent GROUP BY schedule_id, file HAVING bool_or(latest)
           )
           SELECT DISTINCT ON (r.schedule_id) r.schedule_id AS "schedule_id!", max(r.id) AS "pipeline_id!", max(r.iid) AS "pipeline_iid!", count(*) AS "times!"
             FROM recent r JOIN workflows w ON w.schedule_id = r.schedule_id AND w.file = r.file AND r.id > w.passed
            WHERE r.status = 'failed'
            GROUP BY r.schedule_id, r.file
            ORDER BY r.schedule_id, count(*) DESC, max(r.id) DESC"#,
        project_id
    )
    .fetch_all(e)
    .await
}

pub async fn schedule(e: impl PgExecutor<'_>, project_id: i64, id: i64) -> Result<Option<Schedule>> {
    sqlx::query_as!(
        Schedule,
        r#"SELECT s.id, s.project_id, s.description, s.ref AS git_ref, s.cron, s.cron_timezone, s.active, s.owner_id,
                  u.username AS "owner_username?", s.variables_enc, s.next_run_at, s.last_pipeline_id, s.created_at,
                  s.workflow_file, s.workflow
           FROM ci_pipeline_schedules s LEFT JOIN users u ON u.id = s.owner_id
           WHERE s.project_id = $1 AND s.id = $2"#,
        project_id,
        id
    )
    .fetch_optional(e)
    .await
}

pub async fn create_schedule(e: impl PgExecutor<'_>, project_id: i64, owner_id: i64, s: ScheduleInput<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO ci_pipeline_schedules (project_id, owner_id, description, ref, cron, cron_timezone, active, variables_enc, next_run_at,
                                            workflow)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id",
        project_id,
        owner_id,
        s.description,
        s.git_ref,
        s.cron,
        s.cron_timezone,
        s.active,
        s.variables_enc,
        s.next_run_at,
        s.workflow
    )
    .fetch_one(e)
    .await
}

/// Editing makes the editor the owner (pipelines run as them), as GitLab does.
pub async fn update_schedule(e: impl PgExecutor<'_>, id: i64, owner_id: i64, s: ScheduleInput<'_>) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_pipeline_schedules SET owner_id = $2, description = $3, ref = $4, cron = $5, cron_timezone = $6, active = $7,
             variables_enc = $8, next_run_at = $9, workflow = $10
         WHERE id = $1",
        id,
        owner_id,
        s.description,
        s.git_ref,
        s.cron,
        s.cron_timezone,
        s.active,
        s.variables_enc,
        s.next_run_at,
        s.workflow
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete_schedule(e: impl PgExecutor<'_>, project_id: i64, id: i64) -> Result<bool> {
    let n = sqlx::query!("DELETE FROM ci_pipeline_schedules WHERE project_id = $1 AND id = $2", project_id, id)
        .execute(e)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Due schedules, locked for this transaction (several workers never run one twice).
pub async fn due_schedules(c: &mut PgConnection, limit: i64) -> Result<Vec<Schedule>> {
    sqlx::query_as!(
        Schedule,
        r#"SELECT s.id, s.project_id, s.description, s.ref AS git_ref, s.cron, s.cron_timezone, s.active, s.owner_id,
                  NULL::text AS "owner_username?", s.variables_enc, s.next_run_at, s.last_pipeline_id, s.created_at,
                  s.workflow_file, s.workflow
           FROM ci_pipeline_schedules s
           WHERE s.active AND s.next_run_at <= now()
             -- an archived project's schedules wait (they stay on)
             AND NOT EXISTS (SELECT 1 FROM projects p WHERE p.id = s.project_id AND p.archived_at IS NOT NULL)
           ORDER BY s.next_run_at LIMIT $1 FOR UPDATE SKIP LOCKED"#,
        limit
    )
    .fetch_all(&mut *c)
    .await
}

/// A schedule a workflow file declares.
pub struct FileSchedule {
    pub id: i64,
    pub file: String,
    pub git_ref: String,
    pub cron: String,
    pub timezone: String,
    pub active: bool,
}

/// A project's schedules declared by workflow files.
pub async fn file_schedules(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<FileSchedule>> {
    sqlx::query_as!(
        FileSchedule,
        r#"SELECT id, workflow_file AS "file!", ref AS git_ref, cron, cron_timezone AS timezone, active FROM ci_pipeline_schedules
           WHERE project_id = $1 AND workflow_file IS NOT NULL ORDER BY id"#,
        project_id
    )
    .fetch_all(e)
    .await
}

/// Turn a file schedule on again (it was turned off: its owner could no
/// longer run it), as `owner_id`.
pub async fn revive_schedule(e: impl PgExecutor<'_>, id: i64, owner_id: i64, next_run_at: Option<DateTime<Utc>>) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_pipeline_schedules SET active = true, owner_id = $2, next_run_at = $3 WHERE id = $1",
        id,
        owner_id,
        next_run_at
    )
    .execute(e)
    .await?;
    Ok(())
}

/// A schedule a workflow file declares, run as `owner_id` on `git_ref`.
#[allow(clippy::too_many_arguments)]
pub async fn create_file_schedule(
    e: impl PgExecutor<'_>,
    project_id: i64,
    owner_id: i64,
    file: &str,
    description: &str,
    git_ref: &str,
    cron: &str,
    timezone: &str,
    next_run_at: Option<DateTime<Utc>>,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_pipeline_schedules (project_id, owner_id, workflow_file, description, ref, cron, cron_timezone, next_run_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING",
        project_id,
        owner_id,
        file,
        description,
        git_ref,
        cron,
        timezone,
        next_run_at
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Remove schedules (those a workflow file no longer declares).
pub async fn delete_schedules(e: impl PgExecutor<'_>, project_id: i64, ids: &[i64]) -> Result<()> {
    sqlx::query!("DELETE FROM ci_pipeline_schedules WHERE project_id = $1 AND id = ANY($2)", project_id, ids).execute(e).await?;
    Ok(())
}

/// Point a project's file schedules at its default branch, now `git_ref`.
pub async fn move_file_schedules(e: impl PgExecutor<'_>, project_id: i64, git_ref: &str) -> Result<()> {
    sqlx::query!("UPDATE ci_pipeline_schedules SET ref = $2 WHERE project_id = $1 AND workflow_file IS NOT NULL", project_id, git_ref)
        .execute(e)
        .await?;
    Ok(())
}

/// Turn a schedule off (its owner can no longer run it).
pub async fn deactivate_schedule(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("UPDATE ci_pipeline_schedules SET active = false WHERE id = $1", id).execute(e).await?;
    Ok(())
}

pub async fn schedule_ran(e: impl PgExecutor<'_>, id: i64, next_run_at: Option<DateTime<Utc>>, pipeline_id: Option<i64>) -> Result<()> {
    sqlx::query!(
        "UPDATE ci_pipeline_schedules SET next_run_at = $2, last_pipeline_id = coalesce($3, last_pipeline_id) WHERE id = $1",
        id,
        next_run_at,
        pipeline_id
    )
    .execute(e)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------- job token scope

/// May job tokens of `source` read `target`? Yes when `target` lists `source`
/// or has turned the scope check off.
pub async fn job_token_allowed(e: impl PgExecutor<'_>, target: i64, source: i64) -> Result<bool> {
    Ok(sqlx::query_scalar!(
        "SELECT NOT coalesce((SELECT job_token_scope_enabled FROM ci_project_settings WHERE project_id = $1), true)
             OR EXISTS (SELECT 1 FROM ci_job_token_allowlist WHERE project_id = $1 AND source_project_id = $2)",
        target,
        source
    )
    .fetch_one(e)
    .await?
    .unwrap_or(false))
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct AllowedProject {
    pub project_id: i64,
    pub full_path: String,
    pub created_at: DateTime<Utc>,
}

pub async fn allowlist(e: impl PgExecutor<'_>, target: i64) -> Result<Vec<AllowedProject>> {
    sqlx::query_as!(
        AllowedProject,
        "SELECT a.source_project_id AS project_id, r.path AS full_path, a.created_at
         FROM ci_job_token_allowlist a JOIN routes r ON r.source_type = 'project' AND r.source_id = a.source_project_id
         WHERE a.project_id = $1 ORDER BY r.path",
        target
    )
    .fetch_all(e)
    .await
}

pub async fn allow(e: impl PgExecutor<'_>, target: i64, source: i64) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_job_token_allowlist (project_id, source_project_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        target,
        source
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn disallow(e: impl PgExecutor<'_>, target: i64, source: i64) -> Result<bool> {
    let n = sqlx::query!("DELETE FROM ci_job_token_allowlist WHERE project_id = $1 AND source_project_id = $2", target, source)
        .execute(e)
        .await?
        .rows_affected();
    Ok(n > 0)
}

// ---------------------------------------------------------------- job tokens

pub async fn create_build_token(
    e: impl PgExecutor<'_>,
    hash: &[u8],
    project_id: i64,
    user_id: i64,
    build_id: i64,
    expires_at: DateTime<Utc>,
) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO ci_job_tokens (token_hash, project_id, user_id, build_id, expires_at) VALUES ($1, $2, $3, $4, $5) RETURNING id",
        hash,
        project_id,
        user_id,
        build_id,
        expires_at
    )
    .fetch_one(e)
    .await
}

/// The build whose token `hash` was alive when it ended, if it ended within
/// the last `grace_secs`: a job's token ends with the job, in the same
/// transaction as its `finished_at`, so `expires_at >= finished_at` holds for
/// that token only, not for one a requeue ended before a later run.
pub async fn build_by_ended_token(e: impl PgExecutor<'_>, hash: &[u8], grace_secs: i64) -> Result<Option<Build>> {
    sqlx::query_as!(
        Build,
        "SELECT b.id, b.pipeline_id, b.project_id, b.name, b.depth, b.status, b.when_, b.allow_failure, b.needs,
                coalesce(b.spec, (SELECT d.spec FROM ci_job_definitions d WHERE d.id = b.definition_id)) AS \"spec!\", b.retry_max,
                b.retry_when, b.attempt, b.retried, b.tags, b.timeout_secs, b.user_id, b.runner_id, b.failure_reason,
                b.exit_code, b.trace_size, b.trace_archived, b.created_at, b.queued_at, b.started_at, b.finished_at, b.contacted_at,
                b.cancel_requested_at
           FROM ci_job_tokens t JOIN ci_builds b ON b.id = t.build_id
          WHERE t.token_hash = $1 AND b.status IN ('success', 'failed', 'canceled')
            AND b.finished_at > now() - make_interval(secs => $2) AND t.expires_at >= b.finished_at",
        hash,
        grace_secs as f64
    )
    .fetch_optional(e)
    .await
}

/// Job tokens stop working when their job ends.
pub async fn expire_build_tokens(e: impl PgExecutor<'_>, build_id: i64) -> Result<()> {
    sqlx::query!("UPDATE ci_job_tokens SET expires_at = least(expires_at, now()) WHERE build_id = $1", build_id).execute(e).await?;
    Ok(())
}

// ------------------------------------------------------------------ external commit statuses

#[derive(Debug, Clone, Serialize)]
pub struct ExternalStatus {
    pub id: i64,
    pub sha: String,
    pub git_ref: Option<String>,
    pub name: String,
    pub status: String,
    pub description: Option<String>,
    pub target_url: Option<String>,
    pub author_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub struct NewExternalStatus<'a> {
    pub project_id: i64,
    pub sha: &'a str,
    pub git_ref: Option<&'a str>,
    pub name: &'a str,
    pub status: &'a str,
    pub description: Option<&'a str>,
    pub target_url: Option<&'a str>,
    pub author_id: Option<i64>,
}

/// One status per (commit, name): a new state replaces the old one.
pub async fn set_external_status(e: impl PgExecutor<'_>, s: NewExternalStatus<'_>) -> Result<ExternalStatus> {
    sqlx::query_as!(
        ExternalStatus,
        r#"INSERT INTO commit_statuses (project_id, sha, ref, name, status, description, target_url, author_id)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           ON CONFLICT (project_id, sha, name) DO UPDATE SET status = EXCLUDED.status, ref = coalesce(EXCLUDED.ref, commit_statuses.ref),
               description = EXCLUDED.description, target_url = EXCLUDED.target_url, author_id = EXCLUDED.author_id, updated_at = now()
           RETURNING id, sha, ref AS git_ref, name, status, description, target_url, author_id, created_at, updated_at"#,
        s.project_id,
        s.sha,
        s.git_ref,
        s.name,
        s.status,
        s.description,
        s.target_url,
        s.author_id
    )
    .fetch_one(e)
    .await
}

pub async fn external_statuses(e: impl PgExecutor<'_>, project_id: i64, sha: &str) -> Result<Vec<ExternalStatus>> {
    sqlx::query_as!(
        ExternalStatus,
        r#"SELECT id, sha, ref AS git_ref, name, status, description, target_url, author_id, created_at, updated_at
           FROM commit_statuses WHERE project_id = $1 AND sha = $2 ORDER BY id"#,
        project_id,
        sha
    )
    .fetch_all(e)
    .await
}

// ---------------------------------------------------------------- report data (M7)

/// Replace a job's dotenv variables.
pub async fn set_dotenv(conn: &mut PgConnection, build_id: i64, vars: &[(String, String)]) -> Result<()> {
    sqlx::query!("DELETE FROM ci_build_dotenv WHERE build_id = $1", build_id).execute(&mut *conn).await?;
    // all of them in one statement, in file order
    let (keys, values): (Vec<String>, Vec<String>) = vars.iter().cloned().unzip();
    sqlx::query!(
        "INSERT INTO ci_build_dotenv (build_id, position, key, value)
         SELECT $1, (t.ord - 1)::int, t.k, t.v FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS t(k, v, ord)",
        build_id,
        &keys,
        &values
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Dotenv variables of these jobs: (build id, key, value), in file order.
pub async fn dotenv_of(e: impl PgExecutor<'_>, build_ids: &[i64]) -> Result<Vec<(i64, String, String)>> {
    Ok(sqlx::query!("SELECT build_id, key, value FROM ci_build_dotenv WHERE build_id = ANY($1) ORDER BY build_id, position", build_ids)
        .fetch_all(e)
        .await?
        .into_iter()
        .map(|r| (r.build_id, r.key, r.value))
        .collect())
}

pub struct NewTestReport<'a> {
    pub build_id: i64,
    pub pipeline_id: i64,
    pub total: i32,
    pub failed: i32,
    pub errored: i32,
    pub skipped: i32,
    pub duration: f64,
    pub failures: &'a serde_json::Value,
    pub cases: &'a serde_json::Value,
    pub error: Option<&'a str>,
    /// The tests whose file the report does not tell.
    pub unplaced: i32,
}

/// A job's tests in one file (or a Go package's or a crate's folder).
#[derive(Debug, Clone, PartialEq)]
pub struct TestFileCount {
    pub path: String,
    pub total: i32,
    /// Failed or errored.
    pub failed: i32,
    pub skipped: i32,
}

/// A job's JUnit report, and its tests by file (those it had before are replaced).
pub async fn set_test_report(tx: &mut sqlx::PgConnection, r: NewTestReport<'_>, files: &[TestFileCount]) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_build_test_reports (build_id, pipeline_id, total, failed, errored, skipped, duration, failures, cases, error, unplaced)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
         ON CONFLICT (build_id) DO UPDATE SET total = $3, failed = $4, errored = $5, skipped = $6, duration = $7, failures = $8,
             cases = $9, error = $10, unplaced = $11, created_at = now()",
        r.build_id,
        r.pipeline_id,
        r.total,
        r.failed,
        r.errored,
        r.skipped,
        r.duration,
        r.failures,
        r.cases,
        r.error,
        r.unplaced
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM ci_build_test_files WHERE build_id = $1", r.build_id).execute(&mut *tx).await?;
    for chunk in files.chunks(5000) {
        let paths: Vec<&str> = chunk.iter().map(|f| f.path.as_str()).collect();
        let total: Vec<i32> = chunk.iter().map(|f| f.total).collect();
        let failed: Vec<i32> = chunk.iter().map(|f| f.failed).collect();
        let skipped: Vec<i32> = chunk.iter().map(|f| f.skipped).collect();
        sqlx::query!(
            "INSERT INTO ci_build_test_files (build_id, pipeline_id, path, total, failed, skipped)
             SELECT $1, $2, * FROM unnest($3::text[], $4::int[], $5::int[], $6::int[])",
            r.build_id,
            r.pipeline_id,
            &paths as &[&str],
            &total,
            &failed,
            &skipped
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct TestReport {
    pub build_id: i64,
    pub job_name: String,
    pub total: i32,
    pub failed: i32,
    pub errored: i32,
    pub skipped: i32,
    pub duration: f64,
    #[schema(value_type = Object)]
    pub failures: serde_json::Value,
    #[serde(skip)]
    pub cases: serde_json::Value,
    /// Set when the report could not be read.
    pub error: Option<String>,
}

/// Test reports of the latest attempt of each job of a pipeline.
pub async fn test_reports(e: impl PgExecutor<'_>, pipeline_id: i64) -> Result<Vec<TestReport>> {
    sqlx::query_as!(
        TestReport,
        "SELECT t.build_id, b.name AS job_name, t.total, t.failed, t.errored, t.skipped, t.duration, t.failures, t.cases, t.error
           FROM ci_build_test_reports t JOIN ci_builds b ON b.id = t.build_id
          WHERE t.pipeline_id = $1 AND NOT b.retried
          ORDER BY b.depth, b.name",
        pipeline_id
    )
    .fetch_all(e)
    .await
}

/// The pipelines with test reports for a commit (a merge request's head), or
/// for a branch (its target), among finished ones for the branch: the newest
/// of each workflow, newest first, as (id, iid).
pub async fn pipelines_with_tests(
    e: impl PgExecutor<'_>,
    project_id: i64,
    sha: Option<&str>,
    branch: Option<&str>,
) -> Result<Vec<(i64, i64)>> {
    Ok(sqlx::query!(
        r#"SELECT id AS "id!", iid AS "iid!" FROM (
             SELECT DISTINCT ON (coalesce(p.workflow_file, '')) p.id, p.iid, commit_order(p.id, p.first_pipeline_id) AS place FROM ci_pipelines p
              WHERE p.project_id = $1 AND NOT p.tag AND NOT is_system_source(p.source)
                AND ($2::text IS NULL OR p.sha = $2)
                AND ($3::text IS NULL OR (p.ref = $3 AND is_ref_pipeline(p.source, p.merge_request_id) AND p.status IN ('success', 'failed')))
                AND EXISTS (SELECT 1 FROM ci_build_test_reports t WHERE t.pipeline_id = p.id)
              ORDER BY coalesce(p.workflow_file, ''), place DESC, p.id DESC
           ) newest ORDER BY place DESC, id DESC"#,
        project_id,
        sha,
        branch
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| (r.id, r.iid))
    .collect())
}

// ---------------------------------------------------------------- CI keywords

/// Another job of the project's resource group holds it (pending or running),
/// besides `except`.
pub async fn resource_busy(e: impl PgExecutor<'_>, project_id: i64, group: &str, except: i64) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM ci_builds WHERE project_id = $1 AND resource_group = $2 AND id <> $3
                          AND status IN ('pending', 'preparing', 'running', 'canceling')) AS "x!""#,
        project_id,
        group,
        except
    )
    .fetch_one(e)
    .await
}

pub async fn resource_group_of(e: impl PgExecutor<'_>, build_id: i64) -> Result<Option<(i64, String)>> {
    Ok(sqlx::query!("SELECT project_id, resource_group FROM ci_builds WHERE id = $1", build_id)
        .fetch_optional(e)
        .await?
        .and_then(|r| r.resource_group.map(|g| (r.project_id, g))))
}

/// The jobs of a resource group that hold it, wait for it or are about to run
/// again, of pipelines older than `pipeline_id`; those that hold it last.
pub async fn older_in_resource_group(e: impl PgExecutor<'_>, project_id: i64, group: &str, pipeline_id: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM ci_builds WHERE project_id = $1 AND resource_group = $2 AND pipeline_id < $3
                                    AND (status IN ('waiting_for_resource', 'pending', 'preparing', 'running')
                                         OR (status = 'created' AND attempt > 1))
          ORDER BY status IN ('pending', 'preparing', 'running'), id",
        project_id,
        group,
        pipeline_id
    )
    .fetch_all(e)
    .await
}

/// The jobs of a resource group, of pipelines newer than `pipeline_id`, that
/// wait for it or hold it, or ran and ended after `since`.
pub async fn newer_in_resource_group(
    e: impl PgExecutor<'_>,
    project_id: i64,
    group: &str,
    pipeline_id: i64,
    since: DateTime<Utc>,
) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM ci_builds WHERE project_id = $1 AND resource_group = $2 AND pipeline_id > $3
                                    AND (status IN ('waiting_for_resource', 'pending', 'preparing', 'running', 'canceling')
                                         OR (started_at IS NOT NULL AND finished_at >= $4))
          ORDER BY id",
        project_id,
        group,
        pipeline_id,
        since
    )
    .fetch_all(e)
    .await
}

/// The job that gets a resource group once it is free.
pub struct NextWaiting {
    pub id: i64,
    /// Its pipeline when it has `cancel-in-progress`: it goes before the
    /// group's jobs of older ones.
    pub before: Option<i64>,
}

/// The newest pipeline's waiting job with `cancel-in-progress`, else the one
/// that waits the longest.
pub async fn next_waiting(e: impl PgExecutor<'_>, project_id: i64, group: &str) -> Result<Option<NextWaiting>> {
    sqlx::query_as!(
        NextWaiting,
        r#"SELECT id, CASE WHEN coalesce(spec, (SELECT d.spec FROM ci_job_definitions d WHERE d.id = b.definition_id))
                                -> 'forgust_workflow' ->> 'cancel_in_progress' = 'true' THEN pipeline_id END AS before
             FROM ci_builds b WHERE project_id = $1 AND resource_group = $2 AND status = 'waiting_for_resource'
            ORDER BY before DESC NULLS LAST, id LIMIT 1"#,
        project_id,
        group
    )
    .fetch_optional(e)
    .await
}

pub async fn set_scheduled_at(e: impl PgExecutor<'_>, build_id: i64, at: Option<DateTime<Utc>>) -> Result<()> {
    sqlx::query!("UPDATE ci_builds SET scheduled_at = $2 WHERE id = $1", build_id, at).execute(e).await?;
    Ok(())
}

pub async fn scheduled_at(e: impl PgExecutor<'_>, build_id: i64) -> Result<Option<DateTime<Utc>>> {
    Ok(sqlx::query_scalar!("SELECT scheduled_at FROM ci_builds WHERE id = $1", build_id).fetch_optional(e).await?.flatten())
}

/// Delayed jobs whose time has come: (id, pipeline id).
pub async fn due_scheduled(e: impl PgExecutor<'_>) -> Result<Vec<(i64, i64)>> {
    Ok(sqlx::query!("SELECT id, pipeline_id FROM ci_builds WHERE status = 'scheduled' AND scheduled_at <= now() LIMIT 500")
        .fetch_all(e)
        .await?
        .into_iter()
        .map(|r| (r.id, r.pipeline_id))
        .collect())
}

pub async fn set_coverage(e: impl PgExecutor<'_>, build_id: i64, coverage: f64) -> Result<()> {
    sqlx::query!("UPDATE ci_builds SET coverage = $2 WHERE id = $1", build_id, coverage).execute(e).await?;
    Ok(())
}

/// Coverage of jobs, by id.
pub async fn coverages(e: impl PgExecutor<'_>, ids: &[i64]) -> Result<Vec<(i64, f64)>> {
    Ok(sqlx::query!("SELECT id, coverage FROM ci_builds WHERE id = ANY($1) AND coverage IS NOT NULL", ids)
        .fetch_all(e)
        .await?
        .into_iter()
        .filter_map(|r| r.coverage.map(|c| (r.id, c)))
        .collect())
}

/// A pipeline's coverage: the average of its latest jobs that read one from
/// their log (as the pipeline page shows it).
#[derive(Debug, Clone)]
pub struct PipelineCoverage {
    pub id: i64,
    pub iid: i64,
    pub coverage: f64,
}

/// The newest pipeline of a commit (a merge request's head) with a coverage:
/// a finished one first, as a running one averages only part of its jobs.
pub async fn head_coverage(e: impl PgExecutor<'_>, project_id: i64, sha: &str) -> Result<Option<PipelineCoverage>> {
    Ok(sqlx::query!(
        r#"SELECT p.id, p.iid, AVG(b.coverage) AS "coverage!"
             FROM ci_pipelines p JOIN ci_builds b ON b.pipeline_id = p.id
            WHERE p.project_id = $1 AND p.sha = $2 AND NOT p.tag AND NOT is_system_source(p.source)
              AND NOT b.retried AND b.coverage IS NOT NULL
            GROUP BY p.id
            ORDER BY p.status IN ('success', 'failed', 'canceled', 'skipped') DESC, p.id DESC LIMIT 1"#,
        project_id,
        sha
    )
    .fetch_optional(e)
    .await?
    .map(|r| PipelineCoverage { id: r.id, iid: r.iid, coverage: r.coverage }))
}

/// The newest finished pipeline of a branch (a merge request's target, not
/// a merge request's own) with a coverage: walked newest first, each averaged
/// on its own, so that the search stops at the first.
pub async fn branch_coverage(e: impl PgExecutor<'_>, project_id: i64, branch: &str) -> Result<Option<PipelineCoverage>> {
    Ok(sqlx::query!(
        // the last one with a coverage, or one of a newer commit made since that one's first
        r#"WITH last AS (
              SELECT p.id, commit_order(p.id, p.first_pipeline_id) AS place
                FROM ci_pipelines p
                CROSS JOIN LATERAL (SELECT AVG(b.coverage) AS coverage FROM ci_builds b
                                     WHERE b.pipeline_id = p.id AND NOT b.retried AND b.coverage IS NOT NULL) c
               WHERE p.project_id = $1 AND p.ref = $2 AND NOT p.tag AND NOT is_system_source(p.source)
                 AND is_ref_pipeline(p.source, p.merge_request_id) AND p.status IN ('success', 'failed')
                 AND c.coverage IS NOT NULL
               ORDER BY p.id DESC LIMIT 1
           )
           SELECT p.id, p.iid, c.coverage AS "coverage!"
                FROM ci_pipelines p
                CROSS JOIN LATERAL (SELECT AVG(b.coverage) AS coverage FROM ci_builds b
                                     WHERE b.pipeline_id = p.id AND NOT b.retried AND b.coverage IS NOT NULL) c
               WHERE p.project_id = $1 AND p.ref = $2 AND NOT p.tag AND NOT is_system_source(p.source)
                 AND is_ref_pipeline(p.source, p.merge_request_id) AND p.status IN ('success', 'failed')
                 AND c.coverage IS NOT NULL
                 AND p.id BETWEEN (SELECT place FROM last) AND (SELECT id FROM last)
               ORDER BY commit_order(p.id, p.first_pipeline_id) DESC, p.id DESC LIMIT 1"#,
        project_id,
        branch
    )
    .fetch_optional(e)
    .await?
    .map(|r| PipelineCoverage { id: r.id, iid: r.iid, coverage: r.coverage }))
}

/// The coverage a badge shows: the newest successful pipeline of a ref (a
/// branch or a tag) that has one, among its 100 last, and the average of its latest jobs' coverage (of `job`
/// only, when named); none when it has none.
pub async fn badge_coverage(e: impl PgExecutor<'_>, project_id: i64, git_ref: &str, job: Option<&str>) -> Result<Option<f64>> {
    Ok(sqlx::query!(
        r#"SELECT c.coverage
             -- in order before their jobs are read: it stops at the first that has one
             FROM (SELECT id, place FROM (
                     SELECT p.id, commit_order(p.id, p.first_pipeline_id) AS place FROM ci_pipelines p
                      WHERE p.project_id = $1 AND p.ref = $2 AND p.status = 'success'
                        AND NOT is_system_source(p.source) AND is_ref_pipeline(p.source, p.merge_request_id)
                      ORDER BY p.id DESC LIMIT 100) last
                    ORDER BY place DESC, id DESC) p
             CROSS JOIN LATERAL (SELECT AVG(b.coverage) AS coverage FROM ci_builds b
                                  WHERE b.pipeline_id = p.id AND NOT b.retried AND ($3::text IS NULL OR b.name = $3)) c
            WHERE c.coverage IS NOT NULL
            ORDER BY p.place DESC, p.id DESC LIMIT 1"#,
        project_id,
        git_ref,
        job
    )
    .fetch_optional(e)
    .await?
    .and_then(|r| r.coverage))
}

/// The status a badge shows of a branch or a tag: its newest commit's pipelines
/// combined, or the newest pipeline of `workflow` (its name, or its file's,
/// without the folder), on whatever commit it last ran.
pub async fn badge_status(e: impl PgExecutor<'_>, project_id: i64, git_ref: &str, workflow: Option<&str>) -> Result<Option<String>> {
    let statuses = sqlx::query_scalar!(
        r#"WITH newest AS (
             SELECT id, sha FROM ci_pipelines p
              WHERE p.project_id = $1 AND p.ref = $2 AND NOT is_system_source(p.source) AND is_ref_pipeline(p.source, p.merge_request_id)
                AND CASE WHEN $3::text IS NULL THEN starts_commit(p.source)
                         ELSE p.workflow = $3 OR p.workflow_file = '.forgust/workflows/' || $3 END
              ORDER BY p.id DESC LIMIT 1
           )
           SELECT DISTINCT ON (p.workflow_file) p.status
             FROM newest JOIN ci_pipelines p ON p.project_id = $1 AND p.sha = newest.sha AND p.ref = $2
            WHERE NOT is_system_source(p.source) AND is_ref_pipeline(p.source, p.merge_request_id)
              AND ($3::text IS NULL OR p.id = newest.id)
            ORDER BY p.workflow_file, p.id DESC"#,
        project_id,
        git_ref,
        workflow
    )
    .fetch_all(e)
    .await?;
    Ok(combined_status(statuses.iter().map(String::as_str)).map(str::to_owned))
}

/// One file of a coverage report: its lines, ascending, and their hits.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverageFile {
    pub path: String,
    pub lines: Vec<i32>,
    pub hits: Vec<i32>,
}

pub struct NewCoverageReport<'a> {
    pub build_id: i64,
    pub pipeline_id: i64,
    pub unresolved: i32,
    /// Past a limit (the report's or the repository's size): the rest is left out.
    pub truncated: bool,
    pub error: Option<&'a str>,
}

/// Store a job's coverage report (in place of one stored before).
pub async fn set_coverage_report(conn: &mut PgConnection, r: NewCoverageReport<'_>, files: &[CoverageFile]) -> Result<()> {
    let NewCoverageReport { build_id, pipeline_id, unresolved, truncated, error } = r;
    sqlx::query!(
        "INSERT INTO ci_build_coverage_reports (build_id, pipeline_id, files, unresolved, truncated, error)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (build_id) DO UPDATE SET files = $3, unresolved = $4, truncated = $5, error = $6, created_at = now()",
        build_id,
        pipeline_id,
        files.len() as i32,
        unresolved,
        truncated,
        error
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!("DELETE FROM ci_build_coverage_files WHERE build_id = $1", build_id).execute(&mut *conn).await?;
    // a thousand files per statement (5 binds each, under Postgres's 65,535)
    for chunk in files.chunks(1000) {
        sqlx::QueryBuilder::new("INSERT INTO ci_build_coverage_files (build_id, pipeline_id, path, lines, hits) ")
            .push_values(chunk, |mut row, f| {
                row.push_bind(build_id).push_bind(pipeline_id).push_bind(&f.path).push_bind(&f.lines).push_bind(&f.hits);
            })
            .build()
            .execute(&mut *conn)
            .await?;
    }
    // the pipeline's totals, for the coverage history (Analytics)
    crate::analytics_ci::refresh_pipeline_coverage(&mut *conn, pipeline_id).await?;
    Ok(())
}

/// The newest pipeline of a commit whose jobs uploaded a coverage report: a
/// finished one first (a rerun still running holds only part of them).
/// (id, iid).
pub async fn pipeline_with_coverage_report(e: impl PgExecutor<'_>, project_id: i64, sha: &str) -> Result<Option<(i64, i64)>> {
    Ok(sqlx::query!(
        "SELECT p.id, p.iid FROM ci_pipelines p
          WHERE p.project_id = $1 AND p.sha = $2 AND NOT is_system_source(p.source)
            AND EXISTS (SELECT 1 FROM ci_build_coverage_reports r JOIN ci_builds b ON b.id = r.build_id
                         WHERE r.pipeline_id = p.id AND NOT b.retried)
          ORDER BY p.status IN ('success', 'failed', 'canceled', 'skipped') DESC, p.id DESC LIMIT 1",
        project_id,
        sha
    )
    .fetch_optional(e)
    .await?
    .map(|r| (r.id, r.iid)))
}

/// These files' coverage in a pipeline, one row per latest job that reports
/// on the file (the caller merges them).
pub async fn coverage_files(e: impl PgExecutor<'_>, pipeline_id: i64, paths: &[String]) -> Result<Vec<CoverageFile>> {
    Ok(sqlx::query!(
        "SELECT f.path, f.lines, f.hits FROM ci_build_coverage_files f JOIN ci_builds b ON b.id = f.build_id
          WHERE f.pipeline_id = $1 AND f.path = ANY($2) AND NOT b.retried
          ORDER BY f.path, f.build_id",
        pipeline_id,
        paths
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| CoverageFile { path: r.path, lines: r.lines, hits: r.hits })
    .collect())
}

/// A pipeline the Smart View may read coverage from.
#[derive(Debug, Clone)]
pub struct CoverageSource {
    pub id: i64,
    pub iid: i64,
    pub sha: String,
    /// The files its coverage reports name, the reports added up.
    pub files: i64,
}

/// The pipelines whose coverage reports (of their latest jobs) name files, `limit` at most: a
/// commit's first (a finished one first, then the newest), then its branch's from before it (not
/// a tag's, gone through, among its 200 newest), the newest first. The Smart View reads each
/// block's coverage from the first of them that names its files.
pub async fn coverage_sources(
    e: impl PgExecutor<'_>,
    project_id: i64,
    sha: &str,
    branch: &str,
    taken: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<CoverageSource>> {
    Ok(sqlx::query!(
        r#"SELECT id AS "id!", iid AS "iid!", sha AS "sha!", files AS "files!" FROM (
             (SELECT p.id, p.iid, p.sha, c.files, 0 AS rank, p.status IN ('success', 'failed', 'canceled', 'skipped') AS done
                FROM ci_pipelines p
               CROSS JOIN LATERAL (SELECT sum(r.files)::bigint AS files FROM ci_build_coverage_reports r JOIN ci_builds b ON b.id = r.build_id
                                    WHERE r.pipeline_id = p.id AND r.files > 0 AND NOT b.retried) c
               WHERE p.project_id = $1 AND p.sha = $2 AND NOT is_system_source(p.source) AND c.files > 0
               ORDER BY done DESC, p.id DESC LIMIT $4)
             UNION ALL
             -- before the commit's first pipeline, and before it was taken to map (a commit may have
             -- no pipeline): those of later commits are not the map's; among the branch's newest
             -- that went through
             (SELECT p.id, p.iid, p.sha, c.files, 1, true
                FROM (SELECT q.id, q.iid, q.sha FROM ci_pipelines q
                       WHERE q.project_id = $1 AND q.ref = $3 AND NOT q.tag AND NOT is_system_source(q.source)
                         AND q.status IN ('success', 'failed')
                         AND q.id < COALESCE((SELECT min(m.id) FROM ci_pipelines m WHERE m.project_id = $1 AND m.sha = $2), 9223372036854775807)
                         AND q.created_at <= $5
                       ORDER BY q.id DESC LIMIT 200) p
               CROSS JOIN LATERAL (SELECT sum(r.files)::bigint AS files FROM ci_build_coverage_reports r JOIN ci_builds b ON b.id = r.build_id
                                    WHERE r.pipeline_id = p.id AND r.files > 0 AND NOT b.retried) c
               WHERE c.files > 0
               ORDER BY p.id DESC LIMIT $4)
           ) s ORDER BY rank, done DESC, id DESC LIMIT $4"#,
        project_id,
        sha,
        branch,
        limit,
        taken
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| CoverageSource { id: r.id, iid: r.iid, sha: r.sha, files: r.files })
    .collect())
}

/// Each file the coverage reports of these pipelines (of their latest jobs) name, with the
/// first of them, by its place in `pipelines` (from 0), whose reports name it.
pub async fn coverage_first_named(e: impl PgExecutor<'_>, pipelines: &[i64]) -> Result<Vec<(String, usize)>> {
    Ok(sqlx::query!(
        r#"SELECT f.path AS "path!", min(c.n) AS "n!"
             FROM unnest($1::bigint[]) WITH ORDINALITY AS c(id, n)
             JOIN ci_build_coverage_reports r ON r.pipeline_id = c.id AND r.files > 0
             JOIN ci_builds b ON b.id = r.build_id AND NOT b.retried
             JOIN ci_build_coverage_files f ON f.build_id = r.build_id
            GROUP BY f.path"#,
        pipelines
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .filter_map(|r| Some((r.path, usize::try_from(r.n - 1).ok()?)))
    .collect())
}

/// What a pipeline's coverage reports tell of one of its files: the lines they tell (those its
/// tests can run) and those they ran.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverageCount {
    pub path: String,
    pub lines: i64,
    pub covered: i64,
}

/// These files, each in a pipeline whose coverage reports (of its latest jobs) name it, the
/// two lists side by side: a line two jobs report counts once, covered when either ran it.
pub async fn coverage_counts(e: impl PgExecutor<'_>, pipelines: &[i64], paths: &[String]) -> Result<Vec<CoverageCount>> {
    Ok(sqlx::query!(
        r#"WITH f AS (
             SELECT f.pipeline_id, f.path, f.lines, f.hits, count(*) OVER (PARTITION BY f.pipeline_id, f.path) AS reports
               FROM unnest($1::bigint[], $2::text[]) AS w(pipeline_id, path)
               JOIN ci_build_coverage_files f ON f.pipeline_id = w.pipeline_id AND f.path = w.path
               JOIN ci_builds b ON b.id = f.build_id
              WHERE NOT b.retried)
           SELECT path AS "path!", cardinality(lines)::bigint AS "lines!", (SELECT count(*) FROM unnest(hits) h WHERE h > 0) AS "covered!"
             FROM f WHERE reports = 1
           UNION ALL
           SELECT path, count(*), count(*) FILTER (WHERE hit)
             FROM (SELECT f.pipeline_id, f.path, l.n, bool_or(l.h > 0) AS hit
                     FROM f CROSS JOIN LATERAL unnest(f.lines, f.hits) AS l(n, h)
                    WHERE reports > 1
                    GROUP BY f.pipeline_id, f.path, l.n) u
            GROUP BY pipeline_id, path"#,
        pipelines,
        paths
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| CoverageCount { path: r.path, lines: r.lines, covered: r.covered })
    .collect())
}

/// A pipeline the Smart View may read tests from.
#[derive(Debug, Clone)]
pub struct TestSource {
    pub id: i64,
    pub iid: i64,
    pub sha: String,
    /// The files its test reports put tests in, the reports added up.
    pub files: i64,
    /// Its tests whose file the reports do not tell.
    pub unplaced: i64,
}

/// The pipelines whose test reports (of their latest jobs) were read for files and hold tests,
/// `limit` at most, in the order `coverage_sources` gives: a commit's first (a finished one first,
/// then the newest), then its branch's from before it (not a tag's, gone through, among its 200
/// newest), the newest first. The Smart View reads each block's tests from the first of them that
/// has tests in its files.
pub async fn test_sources(
    e: impl PgExecutor<'_>,
    project_id: i64,
    sha: &str,
    branch: &str,
    taken: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<TestSource>> {
    Ok(sqlx::query!(
        r#"SELECT id AS "id!", iid AS "iid!", sha AS "sha!", files AS "files!", unplaced AS "unplaced!" FROM (
             (SELECT p.id, p.iid, p.sha, c.files, u.unplaced, 0 AS rank, p.status IN ('success', 'failed', 'canceled', 'skipped') AS done
                FROM ci_pipelines p
               CROSS JOIN LATERAL (SELECT count(*) AS files FROM ci_build_test_files f JOIN ci_builds b ON b.id = f.build_id
                                    WHERE f.pipeline_id = p.id AND NOT b.retried) c
               CROSS JOIN LATERAL (SELECT coalesce(sum(t.unplaced), 0)::bigint AS unplaced
                                     FROM ci_build_test_reports t JOIN ci_builds b ON b.id = t.build_id
                                    WHERE t.pipeline_id = p.id AND t.unplaced IS NOT NULL AND NOT b.retried) u
               WHERE p.project_id = $1 AND p.sha = $2 AND NOT is_system_source(p.source) AND (c.files > 0 OR u.unplaced > 0)
               ORDER BY done DESC, p.id DESC LIMIT $4)
             UNION ALL
             -- before the commit's first pipeline, and before it was taken to map (a commit may have
             -- no pipeline): those of later commits are not the map's; among the branch's newest
             -- that went through
             (SELECT p.id, p.iid, p.sha, c.files, u.unplaced, 1, true
                FROM (SELECT q.id, q.iid, q.sha FROM ci_pipelines q
                       WHERE q.project_id = $1 AND q.ref = $3 AND NOT q.tag AND NOT is_system_source(q.source)
                         AND q.status IN ('success', 'failed')
                         AND q.id < COALESCE((SELECT min(m.id) FROM ci_pipelines m WHERE m.project_id = $1 AND m.sha = $2), 9223372036854775807)
                         AND q.created_at <= $5
                       ORDER BY q.id DESC LIMIT 200) p
               CROSS JOIN LATERAL (SELECT count(*) AS files FROM ci_build_test_files f JOIN ci_builds b ON b.id = f.build_id
                                    WHERE f.pipeline_id = p.id AND NOT b.retried) c
               CROSS JOIN LATERAL (SELECT coalesce(sum(t.unplaced), 0)::bigint AS unplaced
                                     FROM ci_build_test_reports t JOIN ci_builds b ON b.id = t.build_id
                                    WHERE t.pipeline_id = p.id AND t.unplaced IS NOT NULL AND NOT b.retried) u
               WHERE c.files > 0 OR u.unplaced > 0
               ORDER BY p.id DESC LIMIT $4)
           ) s ORDER BY rank, done DESC, id DESC LIMIT $4"#,
        project_id,
        sha,
        branch,
        limit,
        taken
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| TestSource { id: r.id, iid: r.iid, sha: r.sha, files: r.files, unplaced: r.unplaced })
    .collect())
}

/// Each file the test reports of these pipelines (of their latest jobs) put tests in, with the
/// first of them, by its place in `pipelines` (from 0), whose reports do.
pub async fn test_first_named(e: impl PgExecutor<'_>, pipelines: &[i64]) -> Result<Vec<(String, usize)>> {
    Ok(sqlx::query!(
        r#"SELECT f.path AS "path!", min(c.n) AS "n!"
             FROM unnest($1::bigint[]) WITH ORDINALITY AS c(id, n)
             JOIN ci_build_test_files f ON f.pipeline_id = c.id
             JOIN ci_builds b ON b.id = f.build_id AND NOT b.retried
            GROUP BY f.path"#,
        pipelines
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .filter_map(|r| Some((r.path, usize::try_from(r.n - 1).ok()?)))
    .collect())
}

/// A job's tests in one of a pipeline's files.
#[derive(Debug, Clone, PartialEq)]
pub struct TestCount {
    pub pipeline_id: i64,
    pub path: String,
    pub build_id: i64,
    pub total: i64,
    pub failed: i64,
    pub skipped: i64,
}

/// These files, each in a pipeline whose test reports (of its latest jobs) put tests in it, the
/// two lists side by side: each job's tests in each.
pub async fn test_counts(e: impl PgExecutor<'_>, pipelines: &[i64], paths: &[String]) -> Result<Vec<TestCount>> {
    Ok(sqlx::query!(
        r#"SELECT f.pipeline_id, f.path, f.build_id, f.total::bigint AS "total!", f.failed::bigint AS "failed!", f.skipped::bigint AS "skipped!"
             FROM unnest($1::bigint[], $2::text[]) AS w(pipeline_id, path)
             JOIN ci_build_test_files f ON f.pipeline_id = w.pipeline_id AND f.path = w.path
             JOIN ci_builds b ON b.id = f.build_id
            WHERE NOT b.retried"#,
        pipelines,
        paths
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| TestCount { pipeline_id: r.pipeline_id, path: r.path, build_id: r.build_id, total: r.total, failed: r.failed, skipped: r.skipped })
    .collect())
}

/// A failing test of a pipeline in one of its files.
#[derive(Debug, Clone)]
pub struct TestFailure {
    pub path: String,
    pub job: String,
    /// As the report kept it (suite, classname, name, status, message, output, path).
    pub case: serde_json::Value,
}

/// The failing tests these files hold, each in its pipeline and its block (the three lists side
/// by side), `first` at most of a block, in the pipeline's order of jobs, then the reports' (their
/// latest jobs; the failures a report keeps, 200 at most).
pub async fn test_failures(
    e: impl PgExecutor<'_>,
    pipelines: &[i64],
    paths: &[String],
    blocks: &[String],
    first: i64,
) -> Result<Vec<TestFailure>> {
    Ok(sqlx::query!(
        r#"SELECT path AS "path!", job AS "job!", "case" AS "case!" FROM (
             SELECT w.path, b.name AS job, f.value AS "case", b.depth, f.n,
                    row_number() OVER (PARTITION BY w.block ORDER BY b.depth, b.name, f.n) AS k
               FROM ci_build_test_reports t
               JOIN ci_builds b ON b.id = t.build_id AND NOT b.retried
              CROSS JOIN LATERAL jsonb_array_elements(t.failures) WITH ORDINALITY AS f(value, n)
               JOIN unnest($1::bigint[], $2::text[], $3::text[]) AS w(pipeline_id, path, block)
                 ON w.pipeline_id = t.pipeline_id AND w.path = f.value->>'path'
              WHERE t.pipeline_id = ANY($1) AND t.failed + t.errored > 0) x
            WHERE k <= $4
            ORDER BY depth, job, n"#,
        pipelines,
        paths,
        blocks,
        first
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| TestFailure { path: r.path, job: r.job, case: r.case })
    .collect())
}

/// What tells why a job failed: what stopped it, and the tests its report says fail.
#[derive(Debug, Clone)]
pub struct JobFailure {
    pub build_id: i64,
    /// Its script failed, and it deploys nothing: what it checks is at fault, not the machine it ran
    /// on, an image to pull, its checkout, its artifacts, or where it deploys to.
    pub by_its_script: bool,
    /// Its report came and is not read yet: what fails in it is not known.
    pub unread: bool,
    /// How many of its tests fail (failed or errored): 0 without a report.
    pub failed: i64,
    /// Their names, in the report's order (those it keeps, 200 at most), each with its file (or its
    /// Go package's, its crate's folder) when the report tells it: the two lists side by side.
    pub names: Vec<String>,
    pub paths: Vec<Option<String>>,
}

/// Why each of these jobs failed.
pub async fn job_failures(e: impl PgExecutor<'_>, builds: &[i64]) -> Result<Vec<JobFailure>> {
    sqlx::query_as!(
        JobFailure,
        r#"SELECT b.id AS "build_id!",
                  -- a step that moves files gives no exit code, and git says 128 (a checkout)
                  (b.failure_reason = 'script_failure' AND b.exit_code <> 128
                    AND NOT EXISTS (SELECT 1 FROM deployments d WHERE d.build_id = b.id)) IS TRUE AS "by_its_script!",
                  (t.build_id IS NULL AND EXISTS (
                      SELECT 1 FROM ci_job_artifacts a
                       WHERE a.build_id = b.id AND a.file_type = 'junit' AND (a.expire_at IS NULL OR a.expire_at > now()))) AS "unread!",
                  coalesce(t.failed + t.errored, 0)::bigint AS "failed!",
                  coalesce(f.names, '{}') AS "names!", coalesce(f.paths, '{}') AS "paths!: Vec<Option<String>>"
             FROM ci_builds b
             LEFT JOIN ci_build_test_reports t ON t.build_id = b.id
             LEFT JOIN LATERAL (
                 SELECT array_agg(coalesce(c.value ->> 'name', '') ORDER BY c.n) AS names, array_agg(c.value ->> 'path' ORDER BY c.n) AS paths
                   FROM jsonb_array_elements(t.failures) WITH ORDINALITY AS c(value, n)
             ) f ON true
            WHERE b.id = ANY ($1)"#,
        builds
    )
    .fetch_all(e)
    .await
}

/// The files holding failing tests of these jobs (by their reports): the job, the file, how many.
pub async fn failed_files(e: impl PgExecutor<'_>, builds: &[i64]) -> Result<Vec<(i64, String, i64)>> {
    Ok(sqlx::query!(
        r#"SELECT build_id, path, failed::bigint AS "failed!" FROM ci_build_test_files WHERE build_id = ANY($1) AND failed > 0 ORDER BY build_id, path"#,
        builds
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| (r.build_id, r.path, r.failed))
    .collect())
}

/// What a job's coverage report holds, for its page.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct CoverageReportInfo {
    pub files: i32,
    /// Files of the report that match no file of the repository.
    pub unresolved: i32,
    /// Read only in part: the report or the repository is larger than the limits.
    pub truncated: bool,
    /// Set when a report could not be read.
    pub error: Option<String>,
}

pub async fn coverage_report_info(e: impl PgExecutor<'_>, build_id: i64) -> Result<Option<CoverageReportInfo>> {
    sqlx::query_as!(
        CoverageReportInfo,
        "SELECT files, unresolved, truncated, error FROM ci_build_coverage_reports WHERE build_id = $1",
        build_id
    )
    .fetch_optional(e)
    .await
}

pub async fn instance_key(e: impl PgExecutor<'_>, name: &str) -> Result<Option<String>> {
    sqlx::query_scalar!("SELECT value_enc FROM instance_keys WHERE name = $1", name).fetch_optional(e).await
}

/// Another signs from now on (or no longer does): when the key was retired.
pub async fn retire_instance_key(e: impl PgExecutor<'_>, name: &str, retired: bool) -> Result<()> {
    sqlx::query!(
        "UPDATE instance_keys SET retired_at = CASE WHEN $2 THEN now() END WHERE name = $1 AND (retired_at IS NULL) = $2",
        name,
        retired
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Whether the key was retired in the last `secs` seconds.
pub async fn instance_key_retired_since(e: impl PgExecutor<'_>, name: &str, secs: f64) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM instance_keys
                          WHERE name = $1 AND retired_at > now() - make_interval(secs => $2)) AS "recent!""#,
        name,
        secs
    )
    .fetch_one(e)
    .await
}

/// Store a key unless one exists; returns the one kept.
pub async fn put_instance_key(e: impl PgExecutor<'_>, name: &str, value_enc: &str) -> Result<String> {
    sqlx::query_scalar!(
        "INSERT INTO instance_keys (name, value_enc) VALUES ($1, $2) ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING value_enc",
        name,
        value_enc
    )
    .fetch_one(e)
    .await
}

/// The latest pipeline of each of these branches: (branch, iid, status), as [`latest_pipeline`].
/// Checked at run time.
/// One look into `ci_pipelines_ref_idx` per branch, not every pipeline of each.
pub async fn latest_per_branch(e: impl PgExecutor<'_>, project_id: i64, branches: &[String]) -> Result<Vec<(String, i64, String)>> {
    let rows = sqlx::query(
        "SELECT b.ref, p.iid, p.status FROM unnest($2::text[]) AS b(ref)
          CROSS JOIN LATERAL (SELECT iid, status FROM ci_pipelines
            WHERE project_id = $1 AND ref = b.ref AND NOT tag AND starts_commit(source)
            ORDER BY id DESC LIMIT 1) p",
    )
    .bind(project_id)
    .bind(branches)
    .fetch_all(e)
    .await?;
    rows.into_iter().map(|r| Ok((r.try_get("ref")?, r.try_get("iid")?, r.try_get("status")?))).collect()
}

#[cfg(test)]
mod combined_tests {
    use super::combined_status;

    #[test]
    fn a_commit_passes_once_every_workflow_passed() {
        assert_eq!(combined_status([]), None);
        assert_eq!(combined_status(["success", "success"]), Some("success"));
        assert_eq!(combined_status(["success", "running"]), Some("running"));
        assert_eq!(combined_status(["running", "failed"]), Some("failed"));
        assert_eq!(combined_status(["success", "canceled"]), Some("canceled"));
        assert_eq!(combined_status(["success", "manual"]), Some("manual"));
        // a workflow that skipped all its jobs does not hold the others back
        assert_eq!(combined_status(["success", "skipped"]), Some("success"));
        assert_eq!(combined_status(["skipped"]), Some("skipped"));
    }
}
