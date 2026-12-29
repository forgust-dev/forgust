//! CI/CD API (M4): runners, pipelines, jobs and their logs, CI settings and
//! variables. The runners' own protocol lives in `ci::forgust_runner`.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use forgust_db::ci::{self as cidb, Artifact, Build, Pipeline, ProjectCiSettings, Runner, RunnerJob, RunnerMachine};
use forgust_db::projects::Project;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use super::{group_for, project_for};
use crate::auth::authz::{self, GroupAction, ProjectAction, can_project};
use crate::auth::{Admin, Principal, SignedIn, Viewer};
use crate::ci::schedule::ScheduleWeeks;
use crate::ci::{forgust_runner, pipeline as pl, trace};
use crate::crypto;
use crate::error::{ApiError, ApiResult};
use crate::services;
use crate::state::AppState;

// ================================================================ runners

#[derive(Serialize, ToSchema)]
pub struct RunnerDto {
    #[serde(flatten)]
    pub runner: Runner,
    /// The machine that runs it, once registered.
    pub machine: Option<MachineDto>,
    /// Whether the viewer may edit or delete it.
    pub can_manage: bool,
    /// `online`, `offline`, `never_contacted` or `paused`: online while its
    /// machine is connected.
    pub status: String,
    /// Jobs running on it now.
    pub running_jobs: i64,
}

#[derive(Serialize, ToSchema)]
pub struct MachineDto {
    #[serde(flatten)]
    pub machine: RunnerMachine,
    /// Connected now.
    pub connected: bool,
    /// How its runner's release stands next to the server's.
    pub release: forgust_runner::RunnerRelease,
}

#[derive(Serialize, ToSchema)]
pub struct NewRunnerToken {
    pub id: i64,
    /// Shown once: `forgust-runner register --url <url> --token <token>`, or
    /// `install` for one whose jobs run on the machine itself (`host`).
    pub token: String,
    /// The `<url>` to register it with.
    pub url: String,
}

#[derive(Deserialize, ToSchema)]
pub struct RunnerBody {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "yes")]
    pub run_untagged: bool,
    #[serde(default)]
    pub protected_only: bool,
    /// Missing: not paused (a new runner), unchanged (an update).
    #[serde(default)]
    pub paused: Option<bool>,
    #[serde(default)]
    pub maximum_timeout_secs: Option<i32>,
    /// Its jobs run on its machine itself, without Docker: those with no
    /// image. It needs a tag, which they ask for it by, and is a project's or
    /// a group's, not the instance's. Missing: no (a new runner), unchanged
    /// (an update).
    #[serde(default)]
    pub host: Option<bool>,
}

fn yes() -> bool {
    true
}

/// What a [`RunnerBody`] sets, checked.
struct RunnerSettings {
    /// Normalized.
    tags: Vec<String>,
    run_untagged: bool,
    /// The minimum job timeout applied.
    maximum_timeout_secs: Option<i32>,
}

fn runner_status(r: &Runner, machine: Option<&MachineDto>) -> &'static str {
    // registering records its machine but does not connect it
    match machine {
        _ if r.paused => "paused",
        Some(m) if m.connected => "online",
        Some(m) if m.machine.connected_at.is_some() => "offline",
        _ => "never_contacted",
    }
}

impl RunnerBody {
    /// These settings for a runner of this `kind`, its jobs on its machine
    /// itself or not (`host`).
    fn checked(&self, kind: &str, host: bool) -> ApiResult<RunnerSettings> {
        let mut tags: Vec<String> = self.tags.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        tags.sort();
        tags.dedup();
        if tags.iter().any(|t| t.len() > 64 || t.contains(',')) {
            return Err(ApiError::bad("tags are at most 64 characters, without commas"));
        }
        if host && kind == "instance" {
            return Err(ApiError::bad(
                "a runner without Docker is a project's or a group's: its jobs can read each other's secrets, so they must trust each other",
            ));
        }
        if host && tags.is_empty() {
            return Err(ApiError::bad("a runner without Docker needs a tag: a job without an image asks for it with `runs-on`"));
        }
        // a job without tags has an image: never one for it
        let run_untagged = self.run_untagged && !host;
        if tags.is_empty() && !run_untagged {
            return Err(ApiError::bad("a runner without tags must run untagged jobs"));
        }
        Ok(RunnerSettings { tags, run_untagged, maximum_timeout_secs: self.maximum_timeout_secs.map(|t| t.max(600)) })
    }
}

/// A runner for who manages it, the projects of its caches named.
async fn runner_dto(state: &AppState, p: &Principal, r: Runner) -> ApiResult<RunnerDto> {
    let mut dto = runner_dtos(state, vec![(r, true)]).await?.pop().expect("one in, one out");
    if let Some(cache) = dto.machine.as_mut().and_then(|m| m.machine.cache.as_mut()).filter(|c| !c.projects.is_empty()) {
        // the ids are the runner's own words: a project the viewer can't see isn't named
        let ids: Vec<i64> = cache.projects.iter().map(|c| c.project_id).collect();
        let found = forgust_db::projects::find_many(&state.db, &ids).await?;
        for seen in authz::readable(state, p, ProjectAction::Read, &found).await? {
            for c in cache.projects.iter_mut().filter(|c| c.project_id == seen.id) {
                c.project_path = Some(seen.full_path.clone());
            }
        }
    }
    Ok(dto)
}

/// Whether a Forgust runner's machine is connected: its connection is open,
/// and it was heard from in the last three heartbeats (a server process that
/// died can't record the end of its connections).
fn connected(state: &AppState, m: &RunnerMachine) -> bool {
    let window = chrono::Duration::seconds(i64::from(state.cfg.ci.runner_heartbeat_secs.max(10)) * 3);
    m.connected_at.is_some() && m.disconnected_at.is_none() && Utc::now() - m.contacted_at < window
}

/// Runners with their machines and running jobs (one query each for all of them).
async fn runner_dtos(state: &AppState, runners: Vec<(Runner, bool)>) -> ApiResult<Vec<RunnerDto>> {
    let ids: Vec<i64> = runners.iter().map(|(r, _)| r.id).collect();
    let (machines, running) = tokio::try_join!(cidb::machines_of(&state.db, &ids), cidb::running_jobs_of(&state.db, &ids))?;
    let mut machines: std::collections::HashMap<i64, RunnerMachine> = machines.into_iter().map(|m| (m.runner_id, m)).collect();
    let running: std::collections::HashMap<i64, i64> = running.into_iter().collect();
    Ok(runners
        .into_iter()
        .map(|(r, can_manage)| {
            let mut machine = machines.remove(&r.id).map(|m| MachineDto {
                connected: connected(state, &m),
                release: forgust_runner::RunnerRelease::of(&m.version),
                machine: m,
            });
            // which projects a group's or the instance's runner works for is for who manages it
            if let Some(cache) = machine.as_mut().and_then(|m| m.machine.cache.as_mut()).filter(|_| !can_manage) {
                cache.projects.clear();
            }
            let status = runner_status(&r, machine.as_ref()).to_string();
            RunnerDto { running_jobs: running.get(&r.id).copied().unwrap_or(0), machine, runner: r, can_manage, status }
        })
        .collect())
}

/// The token as its person gets it: with the fingerprint of this
/// server's authority when the runner may use its own TLS.
fn new_token(state: &AppState, id: i64, token: &str) -> NewRunnerToken {
    let (url, pinned) = state.cfg.runner_url();
    let token = match pinned {
        true => forgust_runner_protocol::auth::pinned_token(token, &state.runner_ca.fingerprint()),
        false => token.to_owned(),
    };
    NewRunnerToken { id, token, url }
}

/// What a runner takes, for the audit log.
fn runner_rules(r: &Runner) -> serde_json::Value {
    json!({
        "runner": r.id,
        "kind": r.kind,
        "name": r.description,
        "tags": r.tags,
        "run_untagged": r.run_untagged,
        "protected_only": r.protected_only,
        "paused": r.paused,
        "maximum_timeout_secs": r.maximum_timeout_secs,
        "host": r.host,
    })
}

async fn audit_runner(state: &AppState, p: &Principal, action: &str, r: &Runner) {
    let details = json!({ "runner": r.id, "name": r.description, "kind": r.kind });
    services::audit(state, p, action, services::owner_target(r.project_id, r.group_id), details, None).await;
}

async fn create_runner(
    state: &AppState,
    p: &Principal,
    kind: &str,
    group_id: Option<i64>,
    project_id: Option<i64>,
    user_id: i64,
    b: RunnerBody,
) -> ApiResult<NewRunnerToken> {
    let host = b.host.unwrap_or(false);
    let RunnerSettings { tags, run_untagged, maximum_timeout_secs } = b.checked(kind, host)?;
    let (token, last4) = forgust_runner::new_runner_token();
    let id = cidb::create_runner(
        &state.db,
        cidb::NewRunner {
            kind,
            group_id,
            project_id,
            description: b.description.trim(),
            token_hash: &crypto::token_hash(&token),
            token_last4: &last4,
            tags: &tags,
            run_untagged,
            protected_only: b.protected_only,
            paused: b.paused.unwrap_or(false),
            maximum_timeout_secs,
            host,
            created_by: Some(user_id),
        },
    )
    .await?;
    if let Some(r) = cidb::runner(&state.db, id).await? {
        audit_runner(state, p, "runner_added", &r).await;
    }
    Ok(new_token(state, id, &token))
}

/// Instance runners, which every project may use (administrators only).
#[utoipa::path(get, path = "/api/v1/admin/runners", responses((status = 200, body = [RunnerDto])), tag = "ci")]
pub async fn instance_runners(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<Vec<RunnerDto>>> {
    let list = cidb::instance_runners(&state.db).await?.into_iter().map(|r| (r, true)).collect();
    Ok(Json(runner_dtos(&state, list).await?))
}

/// Create an instance runner; its token is shown only in the answer (administrators; browser session only).
#[utoipa::path(post, path = "/api/v1/admin/runners", request_body = RunnerBody, responses((status = 200, body = NewRunnerToken)), tag = "ci")]
pub async fn create_instance_runner(
    State(state): State<AppState>,
    Admin(me, p): Admin,
    Json(b): Json<RunnerBody>,
) -> ApiResult<Json<NewRunnerToken>> {
    p.may_mint_credentials()?;
    Ok(Json(create_runner(&state, &p, "instance", None, None, me.id, b).await?))
}

/// The group's own runners (group Owners).
#[utoipa::path(get, path = "/api/v1/groups/{id}/runners", responses((status = 200, body = [RunnerDto])), tag = "ci")]
pub async fn group_runners(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<RunnerDto>>> {
    let g = group_for(&state, &p, &id, GroupAction::Admin).await?;
    let list = cidb::runners_of_group(&state.db, g.id).await?.into_iter().map(|r| (r, true)).collect();
    Ok(Json(runner_dtos(&state, list).await?))
}

/// Create a group runner; its token is shown only in the answer (group Owners; browser session, confirmed email).
#[utoipa::path(post, path = "/api/v1/groups/{id}/runners", request_body = RunnerBody, responses((status = 200, body = NewRunnerToken)), tag = "ci")]
pub async fn create_group_runner(
    State(state): State<AppState>,
    SignedIn(me, p): SignedIn,
    Path(id): Path<String>,
    Json(b): Json<RunnerBody>,
) -> ApiResult<Json<NewRunnerToken>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &me)?;
    let g = group_for(&state, &p, &id, GroupAction::Admin).await?;
    if g.kind != "group" {
        return Err(ApiError::bad("runners belong to groups, not personal namespaces"));
    }
    Ok(Json(create_runner(&state, &p, "group", Some(g.id), None, me.id, b).await?))
}

/// Runners the project can use (its own, its groups', the instance's).
#[utoipa::path(get, path = "/api/v1/projects/{id}/runners", responses((status = 200, body = [RunnerDto])), tag = "ci")]
pub async fn project_runners(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<RunnerDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    let mut list = Vec::new();
    // whether the viewer manages a group's runners: once per group
    let mut groups: std::collections::HashMap<i64, bool> = std::collections::HashMap::new();
    for r in cidb::runners_for_project(&state.db, proj.id).await? {
        let manage = match (r.project_id, r.group_id) {
            // the project's own: `project_for(Admin)` above said yes
            (Some(id), _) if id == proj.id => true,
            (_, Some(g)) => match groups.get(&g) {
                Some(m) => *m,
                None => *groups.entry(g).or_insert(may_manage_runner(&state, &p, &r).await?),
            },
            _ => may_manage_runner(&state, &p, &r).await?,
        };
        list.push((r, manage));
    }
    Ok(Json(runner_dtos(&state, list).await?))
}

/// Create a project runner; its token is shown only in the answer (Maintainers; browser session, confirmed email).
#[utoipa::path(post, path = "/api/v1/projects/{id}/runners", request_body = RunnerBody, responses((status = 200, body = NewRunnerToken)), tag = "ci")]
pub async fn create_project_runner(
    State(state): State<AppState>,
    SignedIn(me, p): SignedIn,
    Path(id): Path<String>,
    Json(b): Json<RunnerBody>,
) -> ApiResult<Json<NewRunnerToken>> {
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &me)?;
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(create_runner(&state, &p, "project", None, Some(proj.id), me.id, b).await?))
}

async fn may_manage_runner(state: &AppState, p: &Principal, r: &Runner) -> ApiResult<bool> {
    if p.is_admin() {
        return Ok(true);
    }
    Ok(match (r.kind.as_str(), r.group_id, r.project_id) {
        ("group", Some(g), _) => match forgust_db::namespaces::find(&state.db, g).await? {
            Some(ns) => crate::auth::authz::can_group(state, p, GroupAction::Admin, &ns).await?,
            None => false,
        },
        ("project", _, Some(pid)) => match forgust_db::projects::find(&state.db, pid).await? {
            Some(proj) => can_project(state, p, ProjectAction::Admin, &proj).await?,
            None => false,
        },
        _ => false,
    })
}

async fn managed_runner(state: &AppState, p: &Principal, id: i64) -> ApiResult<Runner> {
    let r = cidb::runner(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    if !may_manage_runner(state, p, &r).await? {
        return Err(ApiError::NotFound);
    }
    Ok(r)
}

/// A runner with its machine (its project's Maintainers, its group's Owners, or administrators).
#[utoipa::path(get, path = "/api/v1/runners/{id}", responses((status = 200, body = RunnerDto)), tag = "ci")]
pub async fn show_runner(State(state): State<AppState>, SignedIn(_, p): SignedIn, Path(id): Path<i64>) -> ApiResult<Json<RunnerDto>> {
    let r = managed_runner(&state, &p, id).await?;
    Ok(Json(runner_dto(&state, &p, r).await?))
}

/// Change a runner's description, tags, flags and timeout (its project's Maintainers, its group's Owners, or admins).
#[utoipa::path(put, path = "/api/v1/runners/{id}", request_body = RunnerBody, responses((status = 200, body = RunnerDto)), tag = "ci")]
pub async fn update_runner(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<i64>,
    Json(b): Json<RunnerBody>,
) -> ApiResult<Json<RunnerDto>> {
    let r = managed_runner(&state, &p, id).await?;
    let host = b.host.unwrap_or(r.host);
    let RunnerSettings { tags, run_untagged, maximum_timeout_secs } = b.checked(&r.kind, host)?;
    cidb::update_runner(
        &state.db,
        r.id,
        cidb::RunnerUpdate {
            description: b.description.trim(),
            tags: &tags,
            run_untagged,
            protected_only: b.protected_only,
            paused: b.paused.unwrap_or(r.paused),
            maximum_timeout_secs,
            host,
        },
    )
    .await?;
    let before = runner_rules(&r);
    let r = cidb::runner(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    let details = services::settings_change(&before, &runner_rules(&r));
    services::audit(&state, &p, "runner_changed", services::owner_target(r.project_id, r.group_id), details, None).await;
    Ok(Json(runner_dto(&state, &p, r).await?))
}

/// Delete a runner (its project's Maintainers, its group's Owners, or administrators).
#[utoipa::path(delete, path = "/api/v1/runners/{id}", responses((status = 200)), tag = "ci")]
pub async fn delete_runner(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    let r = managed_runner(&state, &p, id).await?;
    cidb::delete_runner(&state.db, r.id).await?;
    // a Forgust runner connected to this server process: its session ends
    state.forgust_runners.disconnect(r.id);
    audit_runner(&state, &p, "runner_removed", &r).await;
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Deserialize)]
pub struct RunnerJobsQuery {
    before: Option<i64>,
}

/// The latest jobs a runner ran, 50 at a time, newest first (who may manage it).
#[utoipa::path(
    get,
    path = "/api/v1/runners/{id}/jobs",
    params(("before" = Option<i64>, Query, description = "A job id: the page of jobs before it")),
    responses((status = 200, body = [RunnerJob])),
    tag = "ci"
)]
pub async fn runner_jobs(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<i64>,
    Query(q): Query<RunnerJobsQuery>,
) -> ApiResult<Json<Vec<RunnerJob>>> {
    let r = managed_runner(&state, &p, id).await?;
    Ok(Json(cidb::runner_jobs(&state.db, r.id, q.before, 50).await?))
}

/// A job running on a runner, and where it is.
#[derive(Serialize, ToSchema)]
pub struct RunningJobDto {
    #[serde(flatten)]
    pub job: RunnerJob,
    /// The phase it is in; missing until its runner says one.
    pub phase: Option<PhaseDto>,
    /// What the phase's step is called.
    pub step_name: Option<String>,
}

/// The jobs running on a runner now, the oldest first (who may manage it).
#[utoipa::path(get, path = "/api/v1/runners/{id}/running_jobs", responses((status = 200, body = [RunningJobDto])), tag = "ci")]
pub async fn runner_running_jobs(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<i64>,
) -> ApiResult<Json<Vec<RunningJobDto>>> {
    let r = managed_runner(&state, &p, id).await?;
    let jobs = cidb::running_jobs(&state.db, r.id).await?.into_iter().map(|j| {
        let phase = phases(j.phases, None).pop();
        let step = phase.as_ref().and_then(|p| p.step.as_deref());
        let step_name = step.and_then(|id| crate::ci::workflows::step_name(&j.spec, id)).map(str::to_owned);
        RunningJobDto { job: j.job, phase, step_name }
    });
    Ok(Json(jobs.collect()))
}

/// Replace a runner's token; the new one is shown only in the answer (who may manage it; browser session only).
/// The runner loses its key and machine: the new token registers a new one.
#[utoipa::path(post, path = "/api/v1/runners/{id}/reset_token", responses((status = 200, body = NewRunnerToken)), tag = "ci")]
pub async fn reset_runner_token(
    State(state): State<AppState>,
    SignedIn(me, p): SignedIn,
    Path(id): Path<i64>,
) -> ApiResult<Json<NewRunnerToken>> {
    // a new token is a new runner credential: from the person's own session,
    // as creating the runner is
    p.may_mint_credentials()?;
    super::user::require_confirmed(&state, &me)?;
    let r = managed_runner(&state, &p, id).await?;
    // the runner is unregistered: its key no longer connects
    let token = forgust_runner::rotate_token(&state, r.id).await?;
    state.forgust_runners.disconnect(r.id);
    audit_runner(&state, &p, "runner_token_reset", &r).await;
    Ok(Json(new_token(&state, r.id, &token)))
}

// ================================================================ pipelines

#[derive(Serialize, ToSchema)]
pub struct JobDto {
    pub id: i64,
    pub pipeline_id: i64,
    pub name: String,
    /// Its column in the pipeline's graph: its depth in `needs`.
    pub depth: i32,
    pub status: String,
    #[serde(rename = "when")]
    pub when_: String,
    pub allow_failure: bool,
    pub needs: Vec<String>,
    pub attempt: i32,
    pub retried: bool,
    pub tags: Vec<String>,
    pub failure_reason: Option<String>,
    pub exit_code: Option<i32>,
    pub runner_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub queued_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Seconds spent running (so far, while running).
    pub duration: Option<f64>,
    /// Seconds waiting for a runner.
    pub queued_duration: Option<f64>,
    pub trace_size: i64,
    pub environment: Option<JobEnvironment>,
    /// Asked before someone runs this manual job.
    pub manual_confirmation: Option<String>,
    /// From the log, with `coverage:`.
    pub coverage: Option<f64>,
    /// A delayed job (`scheduled`) starts then.
    pub scheduled_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct JobEnvironment {
    /// The environment's page, once it exists (its first deployment makes it).
    pub id: Option<i64>,
    pub name: String,
    /// start, prepare, stop, verify or access.
    pub action: String,
    pub url: Option<String>,
}

/// Seconds from `start` to `end` (or now, while it lasts).
pub fn secs_between(start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) -> Option<f64> {
    start.map(|s| (end.unwrap_or_else(Utc::now) - s).num_milliseconds() as f64 / 1000.0)
}

impl From<&Build> for JobDto {
    fn from(b: &Build) -> Self {
        let duration = secs_between(b.started_at, b.finished_at);
        // canceled as it waited: it waits no more
        let queued_duration = secs_between(b.queued_at, b.started_at.or(b.finished_at));
        JobDto {
            id: b.id,
            pipeline_id: b.pipeline_id,
            name: b.name.clone(),
            depth: b.depth,
            status: b.status.clone(),
            when_: b.when_.clone(),
            allow_failure: b.allow_failure,
            needs: b.needs.clone(),
            attempt: b.attempt,
            retried: b.retried,
            tags: b.tags.clone(),
            failure_reason: b.failure_reason.clone(),
            exit_code: b.exit_code,
            runner_id: b.runner_id,
            created_at: b.created_at,
            queued_at: b.queued_at,
            started_at: b.started_at,
            finished_at: b.finished_at,
            duration,
            queued_duration,
            trace_size: b.trace_size,
            environment: crate::ci::environments::env_of(b).as_ref().map(|e| JobEnvironment {
                id: None,
                name: e.name.clone(),
                action: e.action.clone(),
                url: e.url.clone(),
            }),
            manual_confirmation: crate::ci::workflows::planned_field(b, "manual_confirmation").and_then(|v| v.as_str()).map(str::to_owned),
            coverage: None,
            scheduled_at: None,
        }
    }
}

/// Fill what a job's row does not hold: coverage, delay, its environment's page.
async fn enrich(state: &AppState, jobs: &mut [JobDto], project_id: i64) -> ApiResult<()> {
    let ids: Vec<i64> = jobs.iter().map(|j| j.id).collect();
    let cov: std::collections::HashMap<i64, f64> = cidb::coverages(&state.db, &ids).await?.into_iter().collect();
    for j in jobs.iter_mut() {
        j.coverage = cov.get(&j.id).copied();
        if j.status == "scheduled" {
            j.scheduled_at = cidb::scheduled_at(&state.db, j.id).await?;
        }
        if let Some(env) = j.environment.as_mut() {
            // the environment its deployment went to (its name expanded), else by the name written
            env.id = match forgust_db::environments::of_build(&state.db, j.id).await? {
                Some(d) => Some(d.environment_id),
                None => forgust_db::environments::by_name(&state.db, project_id, &env.name).await?.map(|e| e.id),
            };
        }
    }
    Ok(())
}

#[derive(Serialize, ToSchema)]
pub struct PipelineDetail {
    #[serde(flatten)]
    pub pipeline: Pipeline,
    /// The graph's columns in order: the `depth`s its jobs have.
    pub columns: Vec<i32>,
    /// Latest attempt of each job, plus older attempts with `retried: true`.
    pub jobs: Vec<JobDto>,
    /// How long it ran so far, in seconds: not the hours before a job was retried, nor those it
    /// waited for someone.
    pub duration: Option<f64>,
    /// While it runs, the moment its duration counts from; null while it doesn't go up.
    pub counts_from: Option<DateTime<Utc>>,
    pub can_run: bool,
    /// Average coverage of its jobs that report one.
    pub coverage: Option<f64>,
    /// The merge request it ran for: its own, the open one from its branch,
    /// or the one whose merge made its commit.
    pub merge_request: Option<forgust_db::merge_requests::MrRef>,
    /// The pipeline whose end started it (`on: workflow`).
    pub upstream: Option<cidb::WorkflowPipeline>,
    /// Its jobs passed, but the workflows that follow it could not be started: Retry starts them.
    pub could_not_follow: bool,
}

#[derive(Deserialize)]
pub struct PipelineQuery {
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    status: Option<String>,
    sha: Option<String>,
    /// those this schedule started (the others are left out)
    schedule_id: Option<i64>,
    page: Option<i64>,
    per_page: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct PipelineSummary {
    #[serde(flatten)]
    pub pipeline: Pipeline,
    /// Each column's status, in order, for the mini graph.
    pub columns: Vec<String>,
    /// How long it ran so far, in seconds: not the hours before a job was retried, nor those it
    /// waited for someone.
    pub duration: Option<f64>,
    /// While it runs, the moment its duration counts from; null while it doesn't go up.
    pub counts_from: Option<DateTime<Utc>>,
}

/// The graph's columns in order (the depths that have jobs).
fn columns(builds: &[&Build]) -> Vec<i32> {
    let mut depths: Vec<i32> = builds.iter().map(|b| b.depth).collect();
    depths.sort();
    depths.dedup();
    depths
}

fn column_statuses(builds: &[&Build]) -> Vec<String> {
    columns(builds).into_iter().map(|d| pl::pipeline_status(builds.iter().copied().filter(|b| b.depth == d)).to_string()).collect()
}

/// The project's pipelines, newest first, by ref, status, sha or schedule (anyone who can read the code).
#[utoipa::path(get, path = "/api/v1/projects/{id}/pipelines", responses((status = 200, body = [PipelineSummary])), tag = "ci")]
pub async fn list_pipelines(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<PipelineQuery>,
) -> ApiResult<Json<Vec<PipelineSummary>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let paging = super::Paging { page: q.page.unwrap_or(1), per_page: q.per_page.unwrap_or(20), search: String::new() };
    let list = match q.schedule_id {
        Some(schedule) => cidb::schedule_pipelines(&state.db, p.id, schedule, paging.limit(), paging.offset()).await?,
        None => {
            cidb::list_pipelines(
                &state.db,
                p.id,
                q.git_ref.as_deref().filter(|s| !s.is_empty()),
                q.status.as_deref().filter(|s| !s.is_empty()),
                q.sha.as_deref().filter(|s| !s.is_empty()),
                paging.limit(),
                paging.offset(),
            )
            .await?
        }
    };
    Ok(Json(summaries(&state, list).await?))
}

/// List rows with their columns' statuses (one query for all pipelines).
async fn summaries(state: &AppState, list: Vec<Pipeline>) -> ApiResult<Vec<PipelineSummary>> {
    let ids: Vec<i64> = list.iter().map(|p| p.id).collect();
    let builds = cidb::live_builds_of_pipelines(&state.db, &ids).await?;
    Ok(list
        .into_iter()
        .map(|pipeline| {
            let live: Vec<&Build> = builds.iter().filter(|b| b.pipeline_id == pipeline.id).collect();
            PipelineSummary {
                columns: column_statuses(&live),
                duration: pipeline.duration(),
                counts_from: pipeline.counts_from(),
                pipeline,
            }
        })
        .collect())
}

async fn pipeline_detail(state: &AppState, p: &Principal, proj: &Project, pipeline: Pipeline) -> ApiResult<PipelineDetail> {
    let builds = cidb::builds_of_pipeline(&state.db, pipeline.id).await?;
    let live: Vec<&Build> = builds.iter().filter(|b| !b.retried).collect();
    let can_run = crate::auth::authz::asking(crate::ci::may_run(state, p, proj, &pipeline.git_ref, pipeline.tag)).await?;
    let mut jobs: Vec<JobDto> = builds.iter().map(JobDto::from).collect();
    enrich(state, &mut jobs, proj.id).await?;
    let covered: Vec<f64> = jobs.iter().filter(|j| !j.retried).filter_map(|j| j.coverage).collect();
    let coverage = (!covered.is_empty()).then(|| covered.iter().sum::<f64>() / covered.len() as f64);
    let merge_request = forgust_db::merge_requests::of_pipeline(
        &state.db,
        proj.id,
        pipeline.merge_request_id,
        &pipeline.git_ref,
        pipeline.tag,
        &pipeline.sha,
    )
    .await?;
    Ok(PipelineDetail {
        merge_request,
        upstream: if pipeline.source == "workflow" { cidb::upstream_of(&state.db, pipeline.id).await? } else { None },
        could_not_follow: pipeline.status == "failed" && cidb::could_not_follow(&state.db, pipeline.id).await?,
        columns: columns(&live),
        jobs,
        duration: pipeline.duration(),
        counts_from: pipeline.counts_from(),
        can_run,
        coverage,
        pipeline,
    })
}

/// A pipeline with its jobs and coverage (anyone who can read the code).
#[utoipa::path(get, path = "/api/v1/projects/{id}/pipelines/{iid}", responses((status = 200, body = PipelineDetail)), tag = "ci")]
pub async fn show_pipeline(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<PipelineDetail>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let pipeline = cidb::pipeline_by_iid(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(pipeline_detail(&state, &v, &p, pipeline).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
}

#[derive(Deserialize, ToSchema)]
pub struct RunPipeline {
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// The workflow file to run (`.forgust/workflows/deploy.yml`); without
    /// it, every workflow with `on: manual`.
    #[serde(default)]
    pub workflow: Option<String>,
    /// The workflows' inputs, by their names, and CI/CD variables for every job.
    #[serde(default)]
    pub variables: Vec<KeyValue>,
}

/// A workflow that can be run by hand.
#[derive(Serialize, ToSchema)]
pub struct ManualWorkflow {
    /// Its file, e.g. `.forgust/workflows/deploy.yml`.
    pub file: String,
    pub name: String,
    pub inputs: Vec<ManualInput>,
    /// Why the file can't be read: its pipeline would fail.
    pub error: Option<String>,
    /// The viewer may run it on this branch or tag.
    pub can_run: bool,
}

/// An input of a workflow's `on: manual`.
#[derive(Serialize, ToSchema)]
pub struct ManualInput {
    pub name: String,
    pub kind: ManualInputKind,
    pub description: Option<String>,
    pub required: bool,
    pub default: Option<String>,
    /// What a `choice` chooses from.
    pub options: Vec<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ManualInputKind {
    String,
    Boolean,
    Number,
    Choice,
}

#[derive(Deserialize)]
pub struct ManualWorkflowsQuery {
    #[serde(rename = "ref")]
    pub git_ref: String,
}

/// The workflows of a branch or tag that can be run by hand, with the inputs each takes (anyone who can read the code).
#[utoipa::path(get, path = "/api/v1/projects/{id}/manual_workflows", params(("ref" = String, Query, description = "Branch or tag")), responses((status = 200, body = [ManualWorkflow])), tag = "ci")]
pub async fn manual_workflows(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<ManualWorkflowsQuery>,
) -> ApiResult<Json<Vec<ManualWorkflow>>> {
    use forgust_workflows::model::InputKind;
    let proj = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let (sha, tag) = crate::ci::resolve_ref(&state, proj.id, &q.git_ref).await?.ok_or(ApiError::NotFound)?;
    let can_run = crate::auth::authz::asking(crate::ci::may_run(&state, &v, &proj, &q.git_ref, tag)).await?;
    let read = crate::ci::workflows::manual(&state, proj.id, &sha).await?;
    let workflows = read.into_iter().map(|(file, wf)| match wf {
        Err(e) => ManualWorkflow { name: file.clone(), file, inputs: vec![], error: Some(e), can_run },
        Ok(wf) => {
            let inputs = wf.on.manual.unwrap_or_default().inputs.into_iter().map(|(name, i)| {
                let (kind, options) = match i.kind {
                    InputKind::String => (ManualInputKind::String, vec![]),
                    InputKind::Boolean => (ManualInputKind::Boolean, vec![]),
                    InputKind::Number => (ManualInputKind::Number, vec![]),
                    InputKind::Choice(options) => (ManualInputKind::Choice, options),
                };
                ManualInput { name, kind, description: i.description, required: i.required, default: i.default, options }
            });
            ManualWorkflow { inputs: inputs.collect(), file, name: wf.name, error: None, can_run }
        }
    });
    Ok(Json(workflows.collect()))
}

#[derive(Deserialize, ToSchema)]
pub struct LintWorkflows {
    /// Branch or tag whose workflows are checked; the default branch without it.
    #[serde(default, rename = "ref")]
    pub git_ref: Option<String>,
    /// The text of a workflow that isn't committed: it alone is checked, beside the ref's others.
    #[serde(default)]
    pub content: Option<String>,
    /// Where `content` goes, `.forgust/workflows/ci.yml` without it.
    #[serde(default)]
    pub file: Option<String>,
}

/// Workflow files, checked.
#[derive(Serialize, ToSchema)]
pub struct WorkflowLint {
    /// The commit they were read at; null in an empty repository.
    pub sha: Option<String>,
    pub workflows: Vec<crate::ci::workflows::LintedWorkflow>,
}

/// Check the workflows of a ref, or one that isn't committed yet, without running anything (anyone signed in who can read the code).
#[utoipa::path(post, path = "/api/v1/projects/{id}/workflow_lint", request_body = LintWorkflows, responses((status = 200, body = WorkflowLint)), tag = "ci")]
pub async fn lint_workflows(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<LintWorkflows>,
) -> ApiResult<Json<WorkflowLint>> {
    use crate::ci::workflows as wfs;
    let proj = project_for(&state, &p, &id, ProjectAction::ReadCode).await?;
    let sha = match req.git_ref.as_deref().or(proj.default_branch.as_deref()) {
        Some(r) => crate::ci::resolve_ref(&state, proj.id, r).await?.map(|(sha, _)| sha),
        None => None,
    };
    if sha.is_none() && req.git_ref.is_some() {
        return Err(ApiError::NotFound);
    }
    // up to 50 files of 512 KiB to parse: not on a thread that serves requests
    let lint =
        async |files: Vec<wfs::File>| tokio::task::spawn_blocking(move || (wfs::lint(&files), files)).await.map_err(anyhow::Error::from);
    let committed = async || match &sha {
        Some(sha) => wfs::files(&state, proj.id, sha).await,
        None => Ok(vec![]),
    };
    let workflows = match (req.content, req.file) {
        (Some(content), file) => {
            let file = file.unwrap_or_else(|| format!("{}/ci.yml", forgust_workflows::DIR));
            if !forgust_workflows::is_workflow_path(&file) {
                return Err(ApiError::bad(format!("a workflow is a .yml or .yaml file directly in {}", forgust_workflows::DIR)));
            }
            let (mut workflows, mut files) = lint(vec![wfs::File::new(file.clone(), content)]).await?;
            // read as it is typed: the others only when it names one of them
            if workflows.iter().any(|w| !w.warnings.is_empty()) {
                files.extend(committed().await?.into_iter().filter(|f| f.path != file));
                workflows = lint(files).await?.0;
                workflows.retain(|w| w.file == file);
            }
            workflows
        }
        (None, Some(_)) => return Err(ApiError::bad("`file` says where `content` goes: give both")),
        (None, None) => lint(committed().await?).await?.0,
    };
    Ok(Json(WorkflowLint { sha, workflows }))
}

/// Run a pipeline for a branch or tag ("Run pipeline").
#[utoipa::path(post, path = "/api/v1/projects/{id}/pipelines", request_body = RunPipeline, responses((status = 200, body = PipelineDetail)), tag = "ci")]
pub async fn run_pipeline(
    State(state): State<AppState>,
    SignedIn(me, p): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<RunPipeline>,
) -> ApiResult<Json<PipelineDetail>> {
    let proj = project_for(&state, &p, &id, ProjectAction::ReadCode).await?;
    let (sha, tag) = runnable_ref(&state, &p, &proj, &req.git_ref).await?;
    check_run_variables(&state, &proj, &sha, req.workflow.as_deref(), &req.variables).await?;
    let created = pl::create(
        &state,
        pl::Trigger {
            tag,
            workflow: req.workflow.as_deref(),
            variables: req.variables.iter().map(|v| (v.key.clone(), v.value.clone())).collect(),
            ..pl::Trigger::new(proj.id, &req.git_ref, &sha, "web", Some(me.id))
        },
    )
    .await?;
    let id = match created {
        // several workflows: the page shows the first one's pipeline
        pl::Created::Pipelines(ids) => *ids.first().ok_or(ApiError::NotFound)?,
        pl::Created::NoConfig => return Err(ApiError::bad("this commit has no workflow in .forgust/workflows")),
        pl::Created::Skipped(why) => return Err(ApiError::bad(format!("no pipeline: {why}"))),
    };
    let pipeline = cidb::pipeline(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(pipeline_detail(&state, &p, &proj, pipeline).await?))
}

/// A branch or tag `p` may run pipelines for: `(sha, is_tag)`.
async fn runnable_ref(state: &AppState, p: &Principal, proj: &Project, name: &str) -> ApiResult<(String, bool)> {
    crate::auth::authz::writable(proj)?;
    let (sha, tag) =
        crate::ci::resolve_ref(state, proj.id, name).await?.ok_or_else(|| ApiError::bad(format!("no branch or tag named {name}")))?;
    if !crate::ci::may_run(state, p, proj, name, tag).await? {
        return Err(ApiError::forbidden("you cannot run pipelines for this ref"));
    }
    Ok((sha, tag))
}

fn check_variable_name(key: &str) -> ApiResult<()> {
    if key.is_empty() || key.len() > 255 || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(ApiError::bad(format!("invalid variable name `{key}`: use letters, digits and underscores")));
    }
    Ok(())
}

/// The names of a run's or a schedule's variables: they are inputs of the
/// workflows it runs (`workflow`, else all those run by hand) too, and only an
/// input's may hold a dash: any other would reach no job.
async fn check_run_variables(state: &AppState, proj: &Project, sha: &str, workflow: Option<&str>, variables: &[KeyValue]) -> ApiResult<()> {
    if !variables.iter().any(|v| v.key.contains('-')) {
        return check_variable_names(&[], variables);
    }
    let mut run = crate::ci::workflows::manual(state, proj.id, sha).await?;
    run.retain(|(file, _)| workflow.is_none_or(|w| w == file));
    check_variable_names(&run, variables)
}

/// [`check_run_variables`] of the workflows `run`, as read.
fn check_variable_names(run: &[(String, Result<forgust_workflows::Workflow, String>)], variables: &[KeyValue]) -> ApiResult<()> {
    let declared =
        |key: &str| run.iter().any(|(_, wf)| wf.as_ref().is_ok_and(|wf| wf.on.manual.as_ref().is_some_and(|m| m.inputs.contains_key(key))));
    for KeyValue { key, .. } in variables {
        if !key.contains('-') {
            check_variable_name(key)?;
        } else if !declared(key) {
            return Err(ApiError::bad(format!(
                "`{key}` is no input of the workflow: a variable's name has letters, digits and underscores"
            )));
        }
    }
    Ok(())
}

async fn runnable_pipeline(state: &AppState, p: &Principal, id: &str, iid: i64) -> ApiResult<(Project, Pipeline)> {
    let proj = project_for(state, p, id, ProjectAction::ReadCode).await?;
    let pipeline = cidb::pipeline_by_iid(&state.db, proj.id, iid).await?.ok_or(ApiError::NotFound)?;
    crate::auth::authz::writable(&proj)?;
    if !crate::ci::may_run(state, p, &proj, &pipeline.git_ref, pipeline.tag).await? {
        return Err(ApiError::forbidden("you cannot run pipelines for this ref"));
    }
    Ok((proj, pipeline))
}

/// Cancel a pipeline's unfinished jobs (Developers; on protected branches, who may push or merge; on protected tags, who may create them).
#[utoipa::path(post, path = "/api/v1/projects/{id}/pipelines/{iid}/cancel", responses((status = 200, body = PipelineDetail)), tag = "ci")]
pub async fn cancel_pipeline(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<PipelineDetail>> {
    let (proj, pipeline) = runnable_pipeline(&state, &p, &id, iid).await?;
    pl::cancel(&state, pipeline.id).await?;
    let pipeline = cidb::pipeline(&state.db, pipeline.id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(pipeline_detail(&state, &p, &proj, pipeline).await?))
}

/// Retry every failed or canceled job.
#[utoipa::path(post, path = "/api/v1/projects/{id}/pipelines/{iid}/retry", responses((status = 200, body = PipelineDetail)), tag = "ci")]
pub async fn retry_pipeline(
    State(state): State<AppState>,
    SignedIn(me, p): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<PipelineDetail>> {
    let (proj, pipeline) = runnable_pipeline(&state, &p, &id, iid).await?;
    pl::retry_failed(&state, pipeline.id, Some(me.id)).await?;
    let pipeline = cidb::pipeline(&state.db, pipeline.id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(pipeline_detail(&state, &p, &proj, pipeline).await?))
}

#[derive(Deserialize)]
pub struct ShaQuery {
    shas: String,
    #[serde(rename = "ref")]
    git_ref: Option<String>,
}

/// What the workflows of each commit say, together and each (commit lists, branch lists).
#[utoipa::path(get, path = "/api/v1/projects/{id}/commit_statuses", params(("shas" = String, Query, description = "Whole SHAs, `,` between them: 200 at most"), ("ref" = Option<String>, Query, description = "A branch: `on_ref` tells what its own pipelines say, those a push to it started")), responses((status = 200, body = [cidb::CommitStatus])), tag = "ci")]
pub async fn commit_statuses(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<ShaQuery>,
) -> ApiResult<Json<Vec<cidb::CommitStatus>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let shas: Vec<String> = q.shas.split(',').filter(|s| forgust_storage::is_valid_oid(s)).take(200).map(String::from).collect();
    let on_ref = async {
        match &q.git_ref {
            Some(branch) => cidb::statuses_on_ref(&state.db, p.id, &shas, branch).await,
            None => Ok(Default::default()),
        }
    };
    let (mut all, mut on_ref) = tokio::try_join!(cidb::statuses_for_shas(&state.db, p.id, &shas), on_ref)?;
    for s in &mut all {
        s.on_ref = on_ref.remove(&s.sha);
    }
    Ok(Json(all))
}

/// The merge request's 20 latest pipelines: its own and its source branch's (anyone who can read the code).
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}/pipelines", responses((status = 200, body = [PipelineSummary])), tag = "ci")]
pub async fn mr_pipelines(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<Vec<PipelineSummary>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let mr = forgust_db::merge_requests::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    let list = cidb::pipelines_of_mr(&state.db, mr.id, &mr.source_branch, p.id, 20).await?;
    let out = summaries(&state, list).await?;
    Ok(Json(out))
}

// ================================================================ jobs

#[derive(Serialize, ToSchema)]
pub struct JobDetail {
    #[serde(flatten)]
    pub job: JobDto,
    pub pipeline_iid: i64,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub sha: String,
    pub runner_description: Option<String>,
    pub artifacts: Vec<Artifact>,
    /// Attempts of this job, newest first (ids).
    pub attempts: Vec<i64>,
    pub can_run: bool,
    /// The one it runs in.
    pub image: Option<String>,
    /// What it pushed to the project's registry and still leads somewhere: a tag pushed again since is
    /// the other job's.
    pub pushed_images: Vec<PushedImage>,
    /// What its coverage report held, once read.
    pub coverage_report: Option<cidb::CoverageReportInfo>,
    /// The `.forgust/workflows` file the job comes from (empty for Forgust's
    /// own, `builtin`).
    pub workflow_file: String,
    /// A job of Forgust's own (built-in Renovate, scanners, AI review,
    /// SBOMs): the instance's Forgust runners take it.
    pub builtin: bool,
    /// Where its time went, as its runner reported (empty before it ran).
    pub phases: Vec<PhaseDto>,
    /// The functions (`uses:`) it runs from registries, as they were pinned.
    pub actions: Vec<ActionPin>,
    /// Why a pending job waits, when no runner could take it now (no runner
    /// with its tags, none of its kind, none online); null when it waits
    /// for a free slot, or isn't pending.
    pub pending_reason: Option<crate::ci::waiting::PendingReason>,
}

/// An image, or a chart, a job pushed.
#[derive(Serialize, ToSchema)]
pub struct PushedImage {
    #[serde(flatten)]
    pub image: forgust_db::registry::BuiltImage,
    /// What to pull, but for its tag: `host/group/project[/name]`.
    pub location: String,
}

/// A function from a registry, an action from a git repository, or a Docker
/// action's image, pinned to what runs.
#[derive(Serialize, ToSchema)]
pub struct ActionPin {
    /// As written, e.g. `registry.example.com/functions/ruff:1` or `actions/setup-node@v4`.
    pub reference: String,
    /// What runs: a function's `sha256:…`, an action's commit.
    pub digest: String,
    /// `function` (`func.yml`, from a registry) or `action` (`action.yml`
    /// from a git repository, or a Docker action's `docker://` image).
    pub kind: String,
    /// An action's repository, where its commit was pinned.
    pub url: Option<String>,
    /// Called by another function or action, and pinned as the job ran;
    /// else pinned with the pipeline (a retry runs the same).
    pub nested: bool,
}

/// A workflow job's pins: what its steps name (pinned in its spec), then
/// what those called (pinned as it ran).
async fn action_pins(state: &AppState, b: &Build, planned: Option<&forgust_workflows::PlannedJob>) -> ApiResult<Vec<ActionPin>> {
    let Some(planned) = planned else { return Ok(vec![]) };
    use forgust_runner_protocol::job::PinKind;
    // (reference, digest, kind, url)
    let mut found: Vec<(String, String, PinKind, Option<String>)> = vec![];
    for s in &planned.steps {
        let Some((reference, digest, kind)) = s.kind.pin() else { continue };
        if !found.iter().any(|(r, ..)| r == reference) {
            found.push((reference.to_owned(), digest.to_owned(), kind, crate::ci::actions::url_of(state, reference)));
        }
    }
    let own = found.len();
    // a local function or action may call others too: only a job without any has none
    if planned.steps.iter().any(|s| matches!(s.kind, forgust_runner_protocol::job::StepKind::Action(_))) {
        for p in forgust_db::ci_actions::of_build(&state.db, b.id).await? {
            // told apart as the planner does
            let kind = crate::ci::actions::pin_kind(&p.reference);
            found.push((p.reference, p.digest, kind, p.url));
        }
    }
    let mut out = Vec::with_capacity(found.len());
    for (i, (reference, digest, kind, url)) in found.into_iter().enumerate() {
        let kind = if kind == PinKind::Function { "function" } else { "action" };
        out.push(ActionPin { reference, digest, kind: kind.into(), url, nested: i >= own });
    }
    Ok(out)
}

/// A phase of a job on a Forgust runner.
#[derive(Serialize, ToSchema)]
pub struct PhaseDto {
    /// `prepare`, `image_pull`, `services`, `container_start`, `step`, or a
    /// transfer step: `cache_restore`, `cache_save`, `artifacts_download`, `artifacts_upload`;
    /// `cleanup` from runners before 0.13 (later ones remove a job's environment after it).
    pub kind: String,
    /// A step's id (script and transfer steps).
    pub step: Option<String>,
    pub started_at: DateTime<Utc>,
    /// Seconds, until the next phase or the end of the job; none while it lasts.
    pub duration: Option<f64>,
}

/// The phases stored by `add_build_phase`, each ending when the next starts
/// and the last when the job finished.
fn phases(stored: Option<serde_json::Value>, finished_at: Option<DateTime<Utc>>) -> Vec<PhaseDto> {
    let list = match stored {
        Some(serde_json::Value::Array(list)) => list,
        _ => return vec![],
    };
    let mut parsed: Vec<(String, Option<String>, i64)> = list
        .iter()
        .filter_map(|p| {
            let kind = p.get("kind")?.as_str()?.to_string();
            let step = p.get("id").and_then(|s| s.as_str()).map(str::to_string);
            Some((kind, step, p.get("at")?.as_i64()?))
        })
        .collect();
    // in the order they started (as sent, unless a reconnect reordered them)
    parsed.sort_by_key(|p| p.2);
    let end = finished_at.map(|f| f.timestamp_millis());
    parsed
        .iter()
        .enumerate()
        .filter_map(|(i, (kind, step, at))| {
            let until = parsed.get(i + 1).map(|n| n.2).or(end);
            Some(PhaseDto {
                kind: kind.clone(),
                step: step.clone(),
                started_at: DateTime::from_timestamp_millis(*at)?,
                duration: until.map(|u| (u - at).max(0) as f64 / 1000.0),
            })
        })
        .collect()
}

pub(crate) async fn load_job(state: &AppState, p: &Principal, id: &str, job_id: i64) -> ApiResult<(Project, Build)> {
    let proj = project_for(state, p, id, ProjectAction::ReadCode).await?;
    let b = cidb::build(&state.db, job_id).await?.filter(|b| b.project_id == proj.id).ok_or(ApiError::NotFound)?;
    Ok((proj, b))
}

/// A job with its pipeline, runner, attempts and artifacts (the archive only when the viewer may download it).
#[utoipa::path(get, path = "/api/v1/projects/{id}/jobs/{job_id}", responses((status = 200, body = JobDetail)), tag = "ci")]
pub async fn show_job(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, job_id)): Path<(String, i64)>,
) -> ApiResult<Json<JobDetail>> {
    let (proj, b) = load_job(&state, &v, &id, job_id).await?;
    let pipeline = cidb::pipeline(&state.db, b.pipeline_id).await?.ok_or(ApiError::NotFound)?;
    let runner_description = match b.runner_id {
        Some(r) => cidb::runner(&state.db, r).await?.map(|r| if r.description.is_empty() { format!("#{}", r.id) } else { r.description }),
        None => None,
    };
    let attempts = cidb::attempt_ids(&state.db, b.pipeline_id, &b.name).await?;
    // the log is not an artifact to list
    let artifacts = cidb::artifacts_of_build(&state.db, b.id).await?.into_iter().filter(|a| a.file_type != "trace").collect();
    let can_run = crate::auth::authz::asking(crate::ci::may_run(&state, &v, &proj, &pipeline.git_ref, pipeline.tag)).await?;
    let planned = crate::ci::workflows::planned_job(&b);
    let image = planned.as_ref().and_then(|job| job.image.as_ref()).map(|i| i.name.clone());
    let mut job = [JobDto::from(&b)];
    enrich(&state, &mut job, proj.id).await?;
    let [job] = job;
    let coverage_report = cidb::coverage_report_info(&state.db, b.id).await?;
    let pushed_images = match state.cfg.registry.enabled {
        true => forgust_db::registry::images_of_build(&state.db, proj.id, b.id).await?,
        false => vec![],
    }
    .into_iter()
    .map(|image| PushedImage { location: crate::registry::location(&state, &proj.full_path, &image.repository), image })
    .collect();
    let phases = phases(cidb::build_phases(&state.db, b.id).await?, b.finished_at);
    let actions = action_pins(&state, &b, planned.as_ref()).await?;
    let pending_reason = match (b.status.as_str(), &planned) {
        ("pending", Some(p)) => crate::ci::waiting::reason(&state, &b, p.image.is_none()).await?,
        _ => None,
    };
    Ok(Json(JobDetail {
        job,
        pipeline_iid: pipeline.iid,
        git_ref: pipeline.git_ref,
        sha: pipeline.sha,
        runner_description,
        artifacts,
        attempts,
        can_run,
        image,
        pushed_images,
        coverage_report,
        builtin: crate::ci::pipeline::is_system(&pipeline.source),
        workflow_file: pipeline.workflow_file,
        phases,
        actions,
        pending_reason,
    }))
}

#[derive(Deserialize)]
pub struct TraceQuery {
    #[serde(default)]
    offset: i64,
}

#[derive(Serialize, ToSchema)]
pub struct TraceChunk {
    /// Byte offset of `content` in the log.
    pub offset: i64,
    /// Total size known now.
    pub size: i64,
    /// Log text from `offset` (raw bytes as UTF-8, invalid sequences replaced).
    pub content: String,
    pub status: String,
    /// The job ended and this is the end of its log: no more bytes will come.
    pub complete: bool,
    /// More bytes are there already: read again from `size` (a log is sent in
    /// pieces of at most 1 MB).
    pub more: bool,
}

/// Largest piece of a log one trace read returns.
const TRACE_PIECE: i64 = 1 << 20;

/// Log bytes from `offset`; poll again (or follow SSE `job` events) for more.
#[utoipa::path(get, path = "/api/v1/projects/{id}/jobs/{job_id}/trace", responses((status = 200, body = TraceChunk)), tag = "ci")]
pub async fn job_trace(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, job_id)): Path<(String, i64)>,
    Query(q): Query<TraceQuery>,
) -> ApiResult<Json<TraceChunk>> {
    let (_, b) = load_job(&state, &v, &id, job_id).await?;
    let offset = q.offset.clamp(0, b.trace_size);
    let bytes = trace::read(&state, &b, offset, TRACE_PIECE).await?;
    let more = offset + (bytes.len() as i64) < b.trace_size;
    // never split a UTF-8 sequence: an incomplete tail waits for the next read
    let ended = pl::is_complete(&b.status);
    let end = match std::str::from_utf8(&bytes) {
        Err(e) if e.error_len().is_none() && (more || !ended) => e.valid_up_to(),
        _ => bytes.len(),
    };
    Ok(Json(TraceChunk {
        offset,
        size: offset + end as i64,
        content: String::from_utf8_lossy(&bytes[..end]).into_owned(),
        status: b.status.clone(),
        complete: ended && !more,
        more,
    }))
}

/// A job's whole log as plain text (anyone who can read the project's code).
#[utoipa::path(get, path = "/api/v1/projects/{id}/jobs/{job_id}/raw", responses((status = 200, content_type = "text/plain")), tag = "ci")]
pub async fn job_raw(State(state): State<AppState>, Viewer(v): Viewer, Path((id, job_id)): Path<(String, i64)>) -> ApiResult<Response> {
    let (_, b) = load_job(&state, &v, &id, job_id).await?;
    if let Some(r) = trace::download(&state, &b).await? {
        return Ok(r);
    }
    let bytes = trace::read(&state, &b, 0, i64::MAX).await?;
    let mut r = Response::new(Body::from(bytes));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    r.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(r)
}

async fn runnable_job(state: &AppState, p: &Principal, id: &str, job_id: i64) -> ApiResult<Build> {
    let (proj, b) = load_job(state, p, id, job_id).await?;
    let pipeline = cidb::pipeline(&state.db, b.pipeline_id).await?.ok_or(ApiError::NotFound)?;
    if !crate::ci::may_run(state, p, &proj, &pipeline.git_ref, pipeline.tag).await? {
        return Err(ApiError::forbidden("you cannot run jobs for this ref"));
    }
    Ok(b)
}

/// Cancel a job; a running one stops at its runner's next update (Developers; on protected branches, who may push or merge; on protected tags, who may create them).
#[utoipa::path(post, path = "/api/v1/projects/{id}/jobs/{job_id}/cancel", responses((status = 200, body = JobDto)), tag = "ci")]
pub async fn cancel_job(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, job_id)): Path<(String, i64)>,
) -> ApiResult<Json<JobDto>> {
    let b = runnable_job(&state, &p, &id, job_id).await?;
    pl::cancel_job(&state, &b).await?;
    let b = cidb::build(&state.db, b.id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(JobDto::from(&b)))
}

/// Retry the latest attempt of a finished job (Developers; on protected branches, who may push or merge; on protected tags, who may create them).
#[utoipa::path(post, path = "/api/v1/projects/{id}/jobs/{job_id}/retry", responses((status = 200, body = JobDto)), tag = "ci")]
pub async fn retry_job(
    State(state): State<AppState>,
    SignedIn(me, p): SignedIn,
    Path((id, job_id)): Path<(String, i64)>,
) -> ApiResult<Json<JobDto>> {
    let b = runnable_job(&state, &p, &id, job_id).await?;
    if !pl::is_complete(&b.status) || b.retried {
        return Err(ApiError::conflict("only the latest attempt of a finished job can be retried"));
    }
    if crate::ci::workflows::planned_job(&b).is_none() {
        return Err(ApiError::conflict("this job is from before workflows: it can't run again"));
    }
    let new_id = pl::retry_job(&state, &b, Some(me.id), pl::Turn::Wait).await?;
    let b = cidb::build(&state.db, new_id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(JobDto::from(&b)))
}

/// Start a manual or delayed job now, as the caller (Developers; on protected branches, who may push or merge; on protected tags, who may create them).
#[utoipa::path(post, path = "/api/v1/projects/{id}/jobs/{job_id}/play", responses((status = 200, body = JobDto)), tag = "ci")]
pub async fn play_job(
    State(state): State<AppState>,
    SignedIn(me, p): SignedIn,
    Path((id, job_id)): Path<(String, i64)>,
) -> ApiResult<Json<JobDto>> {
    let b = runnable_job(&state, &p, &id, job_id).await?;
    if b.status != "manual" && b.status != "scheduled" {
        return Err(ApiError::conflict("only manual and delayed jobs can be started"));
    }
    pl::play_job(&state, &b, Some(me.id), pl::Turn::Wait).await?;
    let b = cidb::build(&state.db, b.id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(JobDto::from(&b)))
}

/// A delayed job waits for someone instead (it becomes manual).
#[utoipa::path(post, path = "/api/v1/projects/{id}/jobs/{job_id}/unschedule", responses((status = 200, body = JobDto)), tag = "ci")]
pub async fn unschedule_job(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, job_id)): Path<(String, i64)>,
) -> ApiResult<Json<JobDto>> {
    let b = runnable_job(&state, &p, &id, job_id).await?;
    let mut tx = state.db.begin().await?;
    let Some(locked) = cidb::build_for_update(&mut tx, b.id).await? else { return Err(ApiError::NotFound) };
    if locked.status != "scheduled" {
        return Err(ApiError::conflict("only delayed jobs can be unscheduled"));
    }
    cidb::set_build_status(&mut *tx, b.id, "manual", None).await?;
    cidb::set_scheduled_at(&mut *tx, b.id, None).await?;
    tx.commit().await?;
    crate::ci::hooks::announce(&state, &b, "manual").await;
    pl::process(&state, b.pipeline_id).await?;
    let b = cidb::build(&state.db, b.id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(JobDto::from(&b)))
}

/// Download a job's artifacts archive.
#[utoipa::path(get, path = "/api/v1/projects/{id}/jobs/{job_id}/artifacts", responses((status = 200, content_type = "application/zip")), tag = "ci")]
pub async fn job_artifacts(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, job_id)): Path<(String, i64)>,
) -> ApiResult<Response> {
    let (_, b) = load_job(&state, &v, &id, job_id).await?;
    let a = cidb::artifact(&state.db, b.id, "archive").await?.ok_or(ApiError::NotFound)?;
    let name = format!("{}-{}-artifacts.zip", b.name, b.id);
    let disposition = crate::blob::disposition(&name, false);
    if let Some(url) =
        state.blobs.presigned_download(&a.blob_key, std::time::Duration::from_secs(300), "application/zip", &disposition).await?
    {
        return Ok((StatusCode::FOUND, [(header::LOCATION, url.to_string())]).into_response());
    }
    trace::blob_download(&state, &a.blob_key, "application/zip", Some(&name)).await?.ok_or(ApiError::NotFound)
}

#[derive(Deserialize)]
pub struct ArtifactPath {
    #[serde(default)]
    path: String,
}

#[derive(Serialize, ToSchema)]
pub struct ArtifactListing {
    /// The folder listed (`""` for the top, else ending with `/`).
    pub path: String,
    pub entries: Vec<crate::ci::archive::Listed>,
    /// The archive has more entries than can be listed.
    pub truncated: bool,
}

/// The archive of a job, readable by the viewer and not expired.
async fn job_archive(state: &AppState, v: &Principal, id: &str, job_id: i64) -> ApiResult<Artifact> {
    let (_, b) = load_job(state, v, id, job_id).await?;
    cidb::artifact(&state.db, b.id, "archive").await?.filter(|a| a.file_format == "zip").ok_or(ApiError::NotFound)
}

/// One folder of a job's artifacts archive.
#[utoipa::path(get, path = "/api/v1/projects/{id}/jobs/{job_id}/artifacts/tree", responses((status = 200, body = ArtifactListing)), tag = "ci")]
pub async fn artifact_tree(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, job_id)): Path<(String, i64)>,
    Query(q): Query<ArtifactPath>,
) -> ApiResult<Json<ArtifactListing>> {
    let a = job_archive(&state, &v, &id, job_id).await?;
    let dir = q.path.trim_start_matches('/');
    let dir = if dir.is_empty() || dir.ends_with('/') { dir.to_string() } else { format!("{dir}/") };
    let (all, truncated) =
        crate::ci::archive::entries(&state, &a.blob_key).await.map_err(|e| ApiError::bad(format!("the archive cannot be read: {e}")))?;
    let entries = crate::ci::archive::children(&all, &dir);
    if !dir.is_empty() && entries.is_empty() {
        return Err(ApiError::NotFound);
    }
    Ok(Json(ArtifactListing { path: dir, entries, truncated }))
}

/// One file of a job's artifacts archive (text and a few media types shown,
/// anything else downloaded).
#[utoipa::path(get, path = "/api/v1/projects/{id}/jobs/{job_id}/artifacts/file", responses((status = 200)), tag = "ci")]
pub async fn artifact_file(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, job_id)): Path<(String, i64)>,
    Query(q): Query<ArtifactPath>,
) -> ApiResult<Response> {
    let a = job_archive(&state, &v, &id, job_id).await?;
    serve_artifact_file(&state, &a, q.path.trim_start_matches('/')).await
}

pub async fn serve_artifact_file(state: &AppState, a: &Artifact, path: &str) -> ApiResult<Response> {
    let (all, _) =
        crate::ci::archive::entries(state, &a.blob_key).await.map_err(|e| ApiError::bad(format!("the archive cannot be read: {e}")))?;
    let e = all.iter().find(|e| e.name == path && !e.is_dir()).ok_or(ApiError::NotFound)?;
    let stream = crate::ci::archive::open(state, &a.blob_key, e).await.map_err(|err| ApiError::bad(err.to_string()))?;
    Ok(crate::services::uploads::safe_file(Body::from_stream(stream), &e.name, Some(e.size), true))
}

// ================================================================ settings and variables

/// The project's CI/CD settings (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/ci/settings", responses((status = 200, body = ProjectCiSettings)), tag = "ci")]
pub async fn ci_settings(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<ProjectCiSettings>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(cidb::settings(&state.db, proj.id).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct CiSettingsBody {
    pub instance_runners_enabled: bool,
    pub only_merge_if_pipeline_succeeds: bool,
    pub job_token_scope_enabled: bool,
    /// Cancel older pipelines of a branch when a new commit's pipeline starts.
    #[serde(default = "yes")]
    pub auto_cancel_redundant: bool,
    /// Merge requests merge through a merge train (needs pipelines to succeed).
    #[serde(default)]
    pub merge_trains_enabled: bool,
    /// No new critical or high security finding left undismissed (a merge check).
    #[serde(default)]
    pub block_new_security_findings: bool,
}

/// Change the project's CI/CD settings: instance runners, older pipelines, merge checks, job token scope (Maintainers).
#[utoipa::path(put, path = "/api/v1/projects/{id}/ci/settings", request_body = CiSettingsBody, responses((status = 200, body = ProjectCiSettings)), tag = "ci")]
pub async fn update_ci_settings(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(b): Json<CiSettingsBody>,
) -> ApiResult<Json<ProjectCiSettings>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    let s = ProjectCiSettings {
        project_id: proj.id,
        instance_runners_enabled: b.instance_runners_enabled,
        only_merge_if_pipeline_succeeds: b.only_merge_if_pipeline_succeeds,
        job_token_scope_enabled: b.job_token_scope_enabled,
        auto_cancel_redundant: b.auto_cancel_redundant,
        merge_trains_enabled: b.merge_trains_enabled,
        block_new_security_findings: b.block_new_security_findings,
    };
    if s.merge_trains_enabled && !s.only_merge_if_pipeline_succeeds {
        return Err(ApiError::bad("merge trains need \"pipelines must succeed\" (a train merges what its pipeline tested)"));
    }
    let before = cidb::settings(&state.db, proj.id).await?;
    cidb::update_settings(&state.db, &s).await?;
    let details = services::settings_change(&before, &s);
    services::audit(&state, &p, "ci_settings_changed", Some(("project", proj.id)), details, None).await;
    Ok(Json(s))
}

#[derive(Serialize, ToSchema)]
pub struct VariableDto {
    pub key: String,
    /// Absent for masked variables: they are write-only. A reference to the secret storage
    /// (`source`) is no secret and is given.
    pub value: Option<String>,
    /// `value`, or `reference`: the value is `mount/path#field`, read when a job starts.
    pub source: String,
    pub variable_type: String,
    pub protected: bool,
    pub masked: bool,
    pub description: String,
}

#[derive(Deserialize, ToSchema)]
pub struct VariableBody {
    pub key: String,
    /// Omit to keep the current value (masked variables are write-only).
    pub value: Option<String>,
    /// `value`, or `reference`: the value is a reference, `mount/path#field`, that
    /// jobs read when they start, always masked. Omit to keep the current one
    /// (`value` for a new variable).
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default = "env_var")]
    pub variable_type: String,
    /// Omit to keep the current setting (false for a new variable).
    #[serde(default)]
    pub protected: Option<bool>,
    #[serde(default)]
    pub masked: Option<bool>,
    #[serde(default)]
    pub description: String,
}

fn env_var() -> String {
    "env_var".into()
}

/// GitLab's masking rules: one line, at least 8 characters, no spaces.
pub fn maskable(value: &str) -> bool {
    value.len() >= 8 && !value.chars().any(|c| c.is_whitespace())
}

fn to_dto(state: &AppState, v: forgust_db::ci_variables::Variable) -> ApiResult<VariableDto> {
    let value = if v.masked && !v.is_reference() { None } else { Some(state.secrets.decrypt_str(&v.value_enc)?) };
    Ok(VariableDto {
        key: v.key,
        value,
        source: v.source,
        variable_type: v.variable_type,
        protected: v.protected,
        masked: v.masked,
        description: v.description,
    })
}

/// The variables of a project or a group, values hidden when masked.
async fn variable_dtos(state: &AppState, project_id: Option<i64>, group_id: Option<i64>) -> ApiResult<Vec<VariableDto>> {
    forgust_db::ci_variables::list(&state.db, project_id, group_id).await?.into_iter().map(|v| to_dto(state, v)).collect()
}

async fn save_variable(state: &AppState, p: &Principal, project_id: Option<i64>, group_id: Option<i64>, b: VariableBody) -> ApiResult<()> {
    check_variable_name(&b.key)?;
    if !["env_var", "file"].contains(&b.variable_type.as_str()) {
        return Err(ApiError::bad("variable_type is env_var or file"));
    }
    let existing = forgust_db::ci_variables::list(&state.db, project_id, group_id).await?.into_iter().find(|v| v.key == b.key);
    let source = b.source.as_deref().or(existing.as_ref().map(|e| e.source.as_str())).unwrap_or("value");
    if !["value", "reference"].contains(&source) {
        return Err(ApiError::bad("source is value or reference"));
    }
    if b.value.is_none() && existing.as_ref().is_some_and(|e| e.source != source) {
        return Err(ApiError::bad("enter the value again to change where it comes from"));
    }
    let value = match (&b.value, &existing) {
        (Some(v), _) => v.clone(),
        (None, Some(e)) => state.secrets.decrypt_str(&e.value_enc)?,
        (None, None) => return Err(ApiError::bad("a value is required")),
    };
    if value.len() > 10_000 {
        return Err(ApiError::bad("values are at most 10,000 characters"));
    }
    let keep = |asked: Option<bool>, now: Option<bool>| asked.or(now).unwrap_or(false);
    let reference = source == "reference";
    let masked = reference || keep(b.masked, existing.as_ref().map(|e| e.masked));
    let protected = keep(b.protected, existing.as_ref().map(|e| e.protected));
    // a masked value is write-only: unmasking it (which shows it) needs it again
    if b.value.is_none() && existing.as_ref().is_some_and(|e| e.masked) && !masked {
        return Err(ApiError::bad("enter the value again to unmask this variable"));
    }
    let value = if reference { value.trim().to_string() } else { value };
    if reference {
        crate::ci::secrets::target(state, &value, None).map_err(|p| ApiError::bad(p.to_string()))?;
    }
    if masked && !reference && !maskable(&value) {
        return Err(ApiError::bad("masked values need at least 8 characters on one line, without spaces"));
    }
    let enc = state.secrets.encrypt(value.as_bytes())?;
    forgust_db::ci_variables::upsert(
        &state.db,
        project_id,
        group_id,
        forgust_db::ci_variables::VariableInput {
            key: &b.key,
            value_enc: &enc,
            source,
            variable_type: &b.variable_type,
            protected,
            masked,
            description: b.description.trim(),
        },
    )
    .await?;
    let rules = |source: &str, kind: &str, protected: bool, masked: bool| json!({ "source": source, "type": kind, "protected": protected, "masked": masked });
    let mut details = rules(source, &b.variable_type, protected, masked);
    details["key"] = b.key.as_str().into();
    details["value_entered"] = b.value.is_some().into();
    details["previous"] = existing.as_ref().map(|e| rules(&e.source, &e.variable_type, e.protected, e.masked)).into();
    services::audit(state, p, "ci_variable_set", services::owner_target(project_id, group_id), details, None).await;
    Ok(())
}

/// The project's CI/CD variables, without the values of masked ones (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/variables", responses((status = 200, body = [VariableDto])), tag = "ci")]
pub async fn project_variables(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<VariableDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(variable_dtos(&state, Some(proj.id), None).await?))
}

/// Create or update a project CI/CD variable; an omitted value keeps the current one (Maintainers).
#[utoipa::path(post, path = "/api/v1/projects/{id}/variables", request_body = VariableBody, responses((status = 200, body = [VariableDto])), tag = "ci")]
pub async fn set_project_variable(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(b): Json<VariableBody>,
) -> ApiResult<Json<Vec<VariableDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    save_variable(&state, &p, Some(proj.id), None, b).await?;
    Ok(Json(variable_dtos(&state, Some(proj.id), None).await?))
}

/// Delete a project CI/CD variable by key (Maintainers).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/variables/{key}", responses((status = 200)), tag = "ci")]
pub async fn delete_project_variable(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, key)): Path<(String, String)>,
) -> ApiResult<Json<serde_json::Value>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    if !forgust_db::ci_variables::delete(&state.db, Some(proj.id), None, &key).await? {
        return Err(ApiError::NotFound);
    }
    services::audit(&state, &p, "ci_variable_removed", Some(("project", proj.id)), json!({ "key": key }), None).await;
    Ok(Json(json!({ "deleted": true })))
}

/// The group's CI/CD variables, without the values of masked ones (group Owners).
#[utoipa::path(get, path = "/api/v1/groups/{id}/variables", responses((status = 200, body = [VariableDto])), tag = "ci")]
pub async fn group_variables(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<VariableDto>>> {
    let g = group_for(&state, &p, &id, GroupAction::Admin).await?;
    Ok(Json(variable_dtos(&state, None, Some(g.id)).await?))
}

/// Create or update a group CI/CD variable; an omitted value keeps the current one (group Owners).
#[utoipa::path(post, path = "/api/v1/groups/{id}/variables", request_body = VariableBody, responses((status = 200, body = [VariableDto])), tag = "ci")]
pub async fn set_group_variable(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(b): Json<VariableBody>,
) -> ApiResult<Json<Vec<VariableDto>>> {
    let g = group_for(&state, &p, &id, GroupAction::Admin).await?;
    save_variable(&state, &p, None, Some(g.id), b).await?;
    Ok(Json(variable_dtos(&state, None, Some(g.id)).await?))
}

/// Delete a group CI/CD variable by key (group Owners).
#[utoipa::path(delete, path = "/api/v1/groups/{id}/variables/{key}", responses((status = 200)), tag = "ci")]
pub async fn delete_group_variable(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, key)): Path<(String, String)>,
) -> ApiResult<Json<serde_json::Value>> {
    let g = group_for(&state, &p, &id, GroupAction::Admin).await?;
    if !forgust_db::ci_variables::delete(&state.db, None, Some(g.id), &key).await? {
        return Err(ApiError::NotFound);
    }
    services::audit(&state, &p, "ci_variable_removed", Some(("namespace", g.id)), json!({ "key": key }), None).await;
    Ok(Json(json!({ "deleted": true })))
}

// ================================================================ job token scope

#[derive(Deserialize, ToSchema)]
pub struct AllowProject {
    /// Path (`group/project`) or numeric id of the project whose job tokens may read this one.
    pub project: String,
}

/// Projects whose CI job tokens may read this one (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/job_token_allowlist", responses((status = 200, body = [forgust_db::ci::AllowedProject])), tag = "ci")]
pub async fn job_token_allowlist(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<forgust_db::ci::AllowedProject>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    Ok(Json(cidb::allowlist(&state.db, proj.id).await?))
}

/// Let another project's CI job tokens read this one (Maintainers; the other project must be visible to them).
#[utoipa::path(post, path = "/api/v1/projects/{id}/job_token_allowlist", request_body = AllowProject, responses((status = 200, body = [forgust_db::ci::AllowedProject])), tag = "ci")]
pub async fn allow_job_token(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Json(b): Json<AllowProject>,
) -> ApiResult<Json<Vec<forgust_db::ci::AllowedProject>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    // you can only name projects you can see
    let source = project_for(&state, &p, b.project.trim().trim_matches('/'), ProjectAction::Read).await?;
    if source.id == proj.id {
        return Err(ApiError::bad("a project's own jobs always have access"));
    }
    cidb::allow(&state.db, proj.id, source.id).await?;
    let details = json!({ "project": source.full_path, "project_id": source.id });
    services::audit(&state, &p, "job_token_access_added", Some(("project", proj.id)), details, None).await;
    Ok(Json(cidb::allowlist(&state.db, proj.id).await?))
}

/// Remove a project from the job token allowlist (Maintainers).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/job_token_allowlist/{source_id}", responses((status = 200)), tag = "ci")]
pub async fn disallow_job_token(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, source_id)): Path<(String, i64)>,
) -> ApiResult<Json<serde_json::Value>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Admin).await?;
    if !cidb::disallow(&state.db, proj.id, source_id).await? {
        return Err(ApiError::NotFound);
    }
    let source = forgust_db::projects::find(&state.db, source_id).await?;
    let details = json!({ "project": source.map(|s| s.full_path), "project_id": source_id });
    services::audit(&state, &p, "job_token_access_removed", Some(("project", proj.id)), details, None).await;
    Ok(Json(json!({ "deleted": true })))
}

// ================================================================ schedules

#[derive(Serialize, ToSchema)]
pub struct ScheduleDto {
    #[serde(flatten)]
    pub schedule: forgust_db::ci::Schedule,
    pub variables: Vec<KeyValueOut>,
    pub last_pipeline: Option<(i64, String)>,
    /// The days around today, in a list asked for in a time zone (`tz`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weeks: Option<ScheduleWeeks>,
}

#[derive(Serialize, ToSchema)]
pub struct KeyValueOut {
    pub key: String,
    pub value: String,
}

#[derive(Deserialize, ToSchema)]
pub struct ScheduleBody {
    #[serde(default)]
    pub description: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub cron: String,
    #[serde(default = "utc")]
    pub cron_timezone: String,
    #[serde(default = "yes")]
    pub active: bool,
    /// The inputs of the workflow it runs, and variables for its jobs.
    #[serde(default)]
    pub variables: Vec<KeyValue>,
    /// The workflow file to run, one that runs by hand; every such one when missing.
    #[serde(default)]
    pub workflow: Option<String>,
}

fn utc() -> String {
    "UTC".into()
}

/// Whether `p` may change, run or read the values of schedule `s`: its owner or a maintainer.
async fn owns_schedule(state: &AppState, p: &Principal, proj: &Project, s: &forgust_db::ci::Schedule) -> ApiResult<bool> {
    Ok(s.owner_id.is_some() && s.owner_id == p.user().map(|u| u.id) || can_project(state, p, ProjectAction::Admin, proj).await?)
}

/// A schedule; its variables' values only for `owner` (they may be the
/// secrets a protected branch's pipeline needs).
async fn schedule_dto(state: &AppState, s: forgust_db::ci::Schedule, owner: bool) -> ApiResult<ScheduleDto> {
    let mut variables: Vec<(String, String)> = match &s.variables_enc {
        Some(enc) => state.secrets.decrypt_json(enc)?,
        None => Vec::new(),
    };
    if !owner {
        variables.iter_mut().for_each(|(_, v)| v.clear());
    }
    let last_pipeline = match s.last_pipeline_id {
        Some(id) => cidb::pipeline(&state.db, id).await?.map(|p| (p.iid, p.status)),
        None => None,
    };
    Ok(ScheduleDto {
        variables: variables.into_iter().map(|(key, value)| KeyValueOut { key, value }).collect(),
        last_pipeline,
        weeks: None,
        schedule: s,
    })
}

/// What a schedule runs and when, for the audit log (never its variables).
fn schedule_rules(s: &cidb::Schedule) -> serde_json::Value {
    json!({
        "schedule": s.id,
        "name": s.description,
        "ref": s.git_ref,
        "cron": s.cron,
        "cron_timezone": s.cron_timezone,
        "active": s.active,
        "workflow": s.workflow,
        "owner_id": s.owner_id,
    })
}

async fn audit_schedule(state: &AppState, p: &Principal, action: &str, s: &cidb::Schedule, before: Option<&cidb::Schedule>) {
    let details = match before {
        Some(b) => services::settings_change(&schedule_rules(b), &schedule_rules(s)),
        None => schedule_rules(s),
    };
    services::audit(state, p, action, Some(("project", s.project_id)), details, None).await;
}

/// What a schedule becomes; `was`: the one it changes.
async fn schedule_input<'a>(
    state: &AppState,
    p: &Principal,
    proj: &Project,
    was: Option<&cidb::Schedule>,
    b: &'a ScheduleBody,
    enc: &'a mut Option<String>,
) -> ApiResult<cidb::ScheduleInput<'a>> {
    crate::ci::schedule::validate(b.cron.trim(), b.cron_timezone.trim()).map_err(ApiError::BadRequest)?;
    // one whose branch is gone, or its workflow, or an input of that one, can still be paused
    let pauses = !b.active && was.is_some_and(|w| w.git_ref == b.git_ref);
    let gone = pauses && crate::ci::resolve_ref(state, proj.id, &b.git_ref).await?.is_none();
    let sha = if gone {
        crate::auth::authz::writable(proj)?;
        String::new()
    } else {
        runnable_ref(state, p, proj, &b.git_ref).await?.0
    };
    if b.active {
        if let Some(w) = &b.workflow {
            let mut run = crate::ci::workflows::manual(state, proj.id, &sha).await?;
            run.retain(|(file, _)| file == w);
            let Some((_, wf)) = run.first() else {
                return Err(ApiError::bad(format!("no workflow `{w}` runs by hand on {}", b.git_ref)));
            };
            let wf = wf.as_ref().map_err(|e| ApiError::BadRequest(e.clone()))?;
            check_variable_names(&run, &b.variables)?;
            // what its runs would all fail on
            let input = |v: &&KeyValue| wf.on.manual.as_ref().is_some_and(|m| m.inputs.contains_key(&v.key));
            let given = b.variables.iter().filter(input).map(|v| (v.key.clone(), v.value.clone())).collect();
            forgust_workflows::plan::resolve_inputs(wf, &given, true).map_err(ApiError::BadRequest)?;
        } else {
            check_run_variables(state, proj, &sha, None, &b.variables).await?;
        }
    }
    *enc = if b.variables.is_empty() {
        None
    } else {
        let pairs: Vec<(&str, &str)> = b.variables.iter().map(|v| (v.key.as_str(), v.value.as_str())).collect();
        Some(state.secrets.encrypt_json(&pairs)?)
    };
    Ok(cidb::ScheduleInput {
        description: b.description.trim(),
        git_ref: &b.git_ref,
        cron: b.cron.trim(),
        cron_timezone: b.cron_timezone.trim(),
        active: b.active,
        variables_enc: enc.as_deref(),
        workflow: b.workflow.as_deref(),
        next_run_at: if b.active { crate::ci::schedule::next_run(b.cron.trim(), b.cron_timezone.trim(), Utc::now()) } else { None },
    })
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SchedulesQuery {
    /// A time zone (`Europe/Paris`): each then says what it did and is still to do around today
    /// (`weeks`), in the days of that zone.
    pub tz: Option<String>,
}

/// The project's pipeline schedules; variable values only for their owner or a Maintainer (Developers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/pipeline_schedules", params(SchedulesQuery), responses((status = 200, body = [ScheduleDto])), tag = "ci")]
pub async fn list_schedules(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path(id): Path<String>,
    Query(q): Query<SchedulesQuery>,
) -> ApiResult<Json<Vec<ScheduleDto>>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Push).await?;
    let zone = q.tz.as_deref().map(crate::ci::schedule::zone).transpose().map_err(ApiError::BadRequest)?;
    let mut out = Vec::new();
    // Maintainer or not: asked once, and only when a schedule is someone
    // else's (an owner's own list causes no admin check, nor its audit)
    let mut maintainer: Option<bool> = None;
    let me = p.user().map(|u| u.id);
    let list = cidb::schedules(&state.db, proj.id).await?;
    let mut weeks = match zone {
        Some(zone) => crate::ci::schedule::weeks(&state, proj.id, &list, zone).await?,
        None => Default::default(),
    };
    for s in list {
        let weeks = weeks.remove(&s.id);
        let owner = if s.owner_id.is_some() && s.owner_id == me {
            true
        } else {
            match maintainer {
                Some(m) => m,
                None => *maintainer.insert(can_project(&state, &p, ProjectAction::Admin, &proj).await?),
            }
        };
        out.push(ScheduleDto { weeks, ..schedule_dto(&state, s, owner).await? });
    }
    Ok(Json(out))
}

/// Create a pipeline schedule owned by the caller (Developers who may run pipelines for its ref).
#[utoipa::path(post, path = "/api/v1/projects/{id}/pipeline_schedules", request_body = ScheduleBody, responses((status = 200, body = ScheduleDto)), tag = "ci")]
pub async fn create_schedule(
    State(state): State<AppState>,
    SignedIn(me, p): SignedIn,
    Path(id): Path<String>,
    Json(b): Json<ScheduleBody>,
) -> ApiResult<Json<ScheduleDto>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Push).await?;
    let mut enc = None;
    let input = schedule_input(&state, &p, &proj, None, &b, &mut enc).await?;
    let sid = cidb::create_schedule(&state.db, proj.id, me.id, input).await?;
    let s = cidb::schedule(&state.db, proj.id, sid).await?.ok_or(ApiError::NotFound)?;
    audit_schedule(&state, &p, "schedule_added", &s, None).await;
    Ok(Json(schedule_dto(&state, s, true).await?))
}

/// A schedule a workflow file declares changes with that file only.
fn from_file(s: &cidb::Schedule) -> ApiResult<()> {
    match &s.workflow_file {
        Some(f) => Err(ApiError::conflict(format!("this schedule comes from `{f}` on the default branch: change it there"))),
        None => Ok(()),
    }
}

/// Change a pipeline schedule; the editor becomes its owner (its owner or a Maintainer, who may run its ref).
#[utoipa::path(put, path = "/api/v1/projects/{id}/pipeline_schedules/{sid}", request_body = ScheduleBody, responses((status = 200, body = ScheduleDto)), tag = "ci")]
pub async fn update_schedule(
    State(state): State<AppState>,
    SignedIn(me, p): SignedIn,
    Path((id, sid)): Path<(String, i64)>,
    Json(b): Json<ScheduleBody>,
) -> ApiResult<Json<ScheduleDto>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Push).await?;
    let current = cidb::schedule(&state.db, proj.id, sid).await?.ok_or(ApiError::NotFound)?;
    from_file(&current)?;
    // saving makes you the owner: someone else's schedule takes a maintainer
    if !owns_schedule(&state, &p, &proj, &current).await? {
        return Err(ApiError::forbidden("only the owner or a maintainer can edit this schedule"));
    }
    let mut enc = None;
    let input = schedule_input(&state, &p, &proj, Some(&current), &b, &mut enc).await?;
    cidb::update_schedule(&state.db, sid, me.id, input).await?;
    let s = cidb::schedule(&state.db, proj.id, sid).await?.ok_or(ApiError::NotFound)?;
    audit_schedule(&state, &p, "schedule_changed", &s, Some(&current)).await;
    Ok(Json(schedule_dto(&state, s, true).await?))
}

/// Delete a pipeline schedule (its owner or a Maintainer).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/pipeline_schedules/{sid}", responses((status = 200)), tag = "ci")]
pub async fn delete_schedule(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, sid)): Path<(String, i64)>,
) -> ApiResult<Json<serde_json::Value>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Push).await?;
    let s = cidb::schedule(&state.db, proj.id, sid).await?.ok_or(ApiError::NotFound)?;
    from_file(&s)?;
    // others' schedules: maintainers only
    if !owns_schedule(&state, &p, &proj, &s).await? {
        return Err(ApiError::forbidden("only the owner or a maintainer can delete this schedule"));
    }
    cidb::delete_schedule(&state.db, proj.id, sid).await?;
    audit_schedule(&state, &p, "schedule_removed", &s, None).await;
    Ok(Json(json!({ "deleted": true })))
}

/// Run a schedule's pipeline now (as its owner).
#[utoipa::path(post, path = "/api/v1/projects/{id}/pipeline_schedules/{sid}/play", responses((status = 200)), tag = "ci")]
pub async fn play_schedule(
    State(state): State<AppState>,
    SignedIn(_, p): SignedIn,
    Path((id, sid)): Path<(String, i64)>,
) -> ApiResult<Json<serde_json::Value>> {
    let proj = project_for(&state, &p, &id, ProjectAction::Push).await?;
    let s = cidb::schedule(&state.db, proj.id, sid).await?.ok_or(ApiError::NotFound)?;
    // it runs as its owner: anyone else would borrow the owner's rights
    if !owns_schedule(&state, &p, &proj, &s).await? {
        return Err(ApiError::forbidden("only the owner or a maintainer can run this schedule"));
    }
    // the caller must be allowed to run pipelines for the ref, too
    runnable_ref(&state, &p, &proj, &s.git_ref).await?;
    let id = crate::ci::schedule::run(&state, &s).await.map_err(|e| ApiError::BadRequest(e.to_string()))?;
    if let Some(pid) = id {
        cidb::schedule_ran(&state.db, s.id, s.next_run_at, Some(pid)).await?;
    }
    let iid = match id {
        Some(pid) => cidb::pipeline(&state.db, pid).await?.map(|p| p.iid),
        None => None,
    };
    Ok(Json(json!({ "pipeline_iid": iid })))
}
