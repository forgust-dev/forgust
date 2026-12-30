//! CI: pipelines from `.forgust/workflows`, Forgust runners, job logs and
//! artifacts. See the architecture (CI) guide.

pub mod actions;
pub mod archive;
pub mod coverage;
pub mod environments;
pub mod forgust_runner;
pub mod hooks;
pub mod keywords;
pub mod leases;
pub mod oidc;
pub mod pipeline;
pub mod reports;
mod runner_logs;
pub mod schedule;
pub mod secrets;
pub mod security;
pub mod seekable;
pub mod test_files;
pub mod trace;
pub mod transfers;
pub mod variables;
pub mod waiting;
pub mod workflows;

use forgust_db::ci::Pipeline;
use forgust_db::projects::Project;

use crate::auth::Principal;
use crate::events::Event;
use crate::jobs::RefUpdate;
use crate::state::AppState;

use variables::Var;

/// Most paths of a commit read at once: to match reports to its files, or for a job's `exists:`.
pub(crate) const MAX_REPO_PATHS: usize = 500_000;

/// Create pipelines for pushed branches and tags, and merge request
/// pipelines for open MRs of pushed branches (when the config has jobs for them).
pub async fn on_push(state: &AppState, project_id: i64, updates: &[RefUpdate], pusher: Option<&Principal>) -> anyhow::Result<()> {
    let Some(p) = forgust_db::projects::find(&state.db, project_id).await? else { return Ok(()) };
    // built-in Renovate rebases its branches on a moved default branch
    if let Some(default) = &p.default_branch
        && let Some(head) = updates.iter().find(|u| u.name.strip_prefix("refs/heads/") == Some(default.as_str()) && !u.is_delete())
    {
        crate::services::renovate::on_default_branch_push(state, project_id, pusher).await;
        // the workflows' schedules follow the default branch
        if let Err(e) =
            crate::ci::workflows::sync_schedules(state, project_id, default, &head.new, pusher.and_then(|p| p.user()).map(|u| u.id)).await
        {
            tracing::warn!(project_id, error = %e, "the workflows' schedules not updated");
        }
        crate::services::scanning::on_default_branch_push(state, project_id).await;
        // the Smart View's map follows the default branch
        crate::services::smart_view::on_default_branch_push(state, &p, &head.new).await;
    }
    // each pushed branch's open merge requests, read once for the scanners and
    // the pipelines below
    let mut open: std::collections::HashMap<&str, Vec<forgust_db::merge_requests::MergeRequest>> = std::collections::HashMap::new();
    for u in updates.iter().filter(|u| !u.is_delete()) {
        let Some(branch) = u.name.strip_prefix("refs/heads/") else { continue };
        let mrs = forgust_db::merge_requests::open_with_source(&state.db, project_id, branch).await?;
        // built-in scanners look at merge requests' new heads
        for mr in &mrs {
            crate::services::scanning::on_merge_request_head(state, &p, mr, &u.new).await;
            crate::services::smart_view::on_merge_request_head(state, &p, mr, &u.new).await;
        }
        open.insert(branch, mrs);
    }
    // pipelines run as a person: pushes by deploy keys or tokens run none
    let Some(user_id) = pusher.and_then(|p| p.user()).map(|u| u.id) else { return Ok(()) };
    for u in updates {
        if u.is_delete() {
            continue;
        }
        let (git_ref, tag) = match (u.name.strip_prefix("refs/heads/"), u.name.strip_prefix("refs/tags/")) {
            (Some(b), _) => (b, false),
            (_, Some(t)) => (t, true),
            _ => continue,
        };
        let trigger = |source, mr| pipeline::Trigger {
            tag,
            before_sha: &u.old,
            merge_request_id: mr,
            ..pipeline::Trigger::new(project_id, git_ref, &u.new, source, Some(user_id))
        };
        if let Err(e) = pipeline::create(state, trigger("push", None)).await {
            tracing::warn!(project_id, git_ref, error = %e, "pipeline not created");
        }
        if !tag {
            for mr in open.get(git_ref).into_iter().flatten() {
                // the push may be handled after (or while) the MR was opened on
                // this very commit, which starts its pipeline too
                if let Err(e) = mr_pipeline_once(state, mr.id, &u.new, trigger("merge_request_event", Some(mr.id))).await {
                    tracing::warn!(project_id, mr = mr.iid, error = %e, "merge request pipeline not created");
                }
            }
        }
    }
    Ok(())
}

/// A merge request pipeline for the MR's current head (on MR creation).
pub async fn on_merge_request(
    state: &AppState,
    project_id: i64,
    mr: &forgust_db::merge_requests::MergeRequest,
    user_id: i64,
) -> anyhow::Result<()> {
    let Some(sha) = state.storage.resolve(project_id, &format!("refs/heads/{}", mr.source_branch)).await? else { return Ok(()) };
    if let Some(p) = forgust_db::projects::find(&state.db, project_id).await? {
        crate::services::scanning::on_merge_request_head(state, &p, mr, &sha).await;
        crate::services::smart_view::on_merge_request_head(state, &p, mr, &sha).await;
    }
    // the push of this commit, handled first or at the same time, may start it too
    mr_pipeline_once(
        state,
        mr.id,
        &sha,
        pipeline::Trigger {
            merge_request_id: Some(mr.id),
            ..pipeline::Trigger::new(project_id, &mr.source_branch, &sha, "merge_request_event", Some(user_id))
        },
    )
    .await
}

/// A merge request was reopened: its workflows with the `reopened` action.
pub async fn on_merge_request_reopened(
    state: &AppState,
    project_id: i64,
    mr: &forgust_db::merge_requests::MergeRequest,
    user_id: i64,
) -> anyhow::Result<()> {
    let Some(sha) = state.storage.resolve(project_id, &format!("refs/heads/{}", mr.source_branch)).await? else { return Ok(()) };
    pipeline::create(
        state,
        pipeline::Trigger {
            merge_request_id: Some(mr.id),
            reopened: true,
            ..pipeline::Trigger::new(project_id, &mr.source_branch, &sha, "merge_request_event", Some(user_id))
        },
    )
    .await?;
    Ok(())
}

/// Create a merge request pipeline for `sha` unless one exists: the check and
/// the creation hold a lock on (MR, commit), so a push and the MR's opening
/// handled at the same time start one pipeline, not two.
async fn mr_pipeline_once(state: &AppState, mr_id: i64, sha: &str, trigger: pipeline::Trigger<'_>) -> anyhow::Result<()> {
    let mut lock = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("mr-pipeline:{mr_id}:{sha}"))
        .execute(&mut *lock)
        .await?;
    if !forgust_db::ci::has_mr_pipeline(&state.db, mr_id, sha).await? {
        pipeline::create(state, trigger).await?;
    }
    // released once the pipeline is committed: the next one sees it
    lock.commit().await?;
    Ok(())
}

/// Whether `p` may run pipelines (and jobs) for `git_ref`: Developer+, and on
/// a protected branch, someone who may push or merge there, on a protected
/// tag, someone who may create it (as GitLab): its pipelines get the protected
/// variables.
pub async fn may_run(state: &AppState, p: &Principal, proj: &Project, git_ref: &str, tag: bool) -> crate::error::ApiResult<bool> {
    use crate::auth::authz::{ProjectAction, can_project};
    if !can_project(state, p, ProjectAction::Push, proj).await? {
        return Ok(false);
    }
    if tag {
        return crate::services::mr::tag_rights(state, p, proj, git_ref).await;
    }
    crate::services::mr::branch_rights(state, p, proj, git_ref, true).await
}

/// [`may_run`] for many refs (a ref, and whether it is a tag), the project's rules read once. It only answers: what
/// runs something asks `may_run`, which also audits it.
pub async fn may_run_on(state: &AppState, p: &Principal, proj: &Project) -> crate::error::ApiResult<impl Fn(&str, bool) -> bool + use<>> {
    use crate::auth::authz::{ProjectAction, asking, can_project, project_role};
    use forgust_db::{access::DEVELOPER, protected_branches as rules};
    let runs = !proj.archived() && p.direct_user().is_some() && asking(can_project(state, p, ProjectAction::Push, proj)).await?;
    let level = if runs { asking(project_role(state, p, proj)).await?.level } else { 0 };
    let (branches, tags) = tokio::try_join!(rules::list(&state.db, proj.id), rules::tags(&state.db, proj.id))?;
    Ok(move |git_ref: &str, tag: bool| {
        level >= DEVELOPER
            && match tag {
                true => rules::tag_refusal(&tags, git_ref, level).is_none(),
                false => crate::services::mr::branch_allows(&rules::matching(&branches, git_ref), level, true),
            }
    })
}

/// `name` as a branch, else as a tag: `(sha, is_tag)`.
pub async fn resolve_ref(state: &AppState, project_id: i64, name: &str) -> anyhow::Result<Option<(String, bool)>> {
    if let Some(sha) = state.storage.resolve(project_id, &format!("refs/heads/{name}")).await? {
        return Ok(Some((sha, false)));
    }
    Ok(state.storage.resolve(project_id, &format!("refs/tags/{name}")).await?.map(|sha| (sha, true)))
}

/// Persistent ref that pins the pipeline's commit while jobs fetch it.
pub fn pipeline_ref(pipeline_id: i64) -> String {
    format!("refs/pipelines/{pipeline_id}")
}

/// `refs/pipelines/<id>` keeps the pipeline's commit fetchable by its jobs
/// even after the branch moves on (hidden from clients like keep-around refs).
pub async fn pin_commit(state: &AppState, project_id: i64, pipeline_id: i64, sha: &str) {
    if let Err(e) = state.storage.update_ref(project_id, &pipeline_ref(pipeline_id), sha, None).await {
        tracing::warn!(project_id, pipeline_id, error = %e, "pipeline ref not written");
    }
}

pub async fn unpin_commit(state: &AppState, project_id: i64, pipeline_id: i64) {
    if let Err(e) = state.storage.delete_ref(project_id, &pipeline_ref(pipeline_id), None).await {
        tracing::debug!(project_id, pipeline_id, error = %e, "pipeline ref not removed");
    }
}

/// What only Forgust's own jobs get: built-in
/// Renovate's token and settings, AI review's model. Only ever for the
/// project's own bot of that feature, with the feature on (an error otherwise).
pub async fn builtin_job_variables(
    state: &AppState,
    project: &Project,
    pipeline: &Pipeline,
    user: Option<&forgust_db::users::User>,
    timeout_secs: i64,
) -> anyhow::Result<Vec<Var>> {
    match pipeline.source.as_str() {
        crate::services::renovate::SOURCE => {
            let settings = forgust_db::renovate::get(&state.db, project.id).await?.filter(|s| s.enabled);
            let bot = user
                .filter(|u| u.user_type == "renovate_bot" && settings.as_ref().and_then(|s| s.bot_user_id) == Some(u.id))
                .ok_or_else(|| anyhow::anyhow!("a Renovate job not run by the project's Renovate bot"))?;
            crate::services::renovate::job_variables(state, project, settings.as_ref(), bot, timeout_secs).await
        }
        crate::services::ai_review::SOURCE => crate::services::ai_review::job_variables(state, project, pipeline.id, user).await,
        _ => Ok(Vec::new()),
    }
}

/// The CI/CD variables of a project's settings.
#[derive(Default)]
pub struct SettingsVariables {
    pub values: Vec<Var>,
    /// Those read from the secret storage when a job starts.
    pub references: Vec<secrets::Wanted>,
}

/// CI/CD variables of the project's groups and the project (the closest one of
/// each name); protected ones only on protected refs.
pub async fn settings_variables(state: &AppState, project: &Project, protected_ref: bool) -> anyhow::Result<SettingsVariables> {
    let mut rows = forgust_db::ci_variables::for_project(&state.db, project.id, &project.traversal_ids).await?;
    rows.retain(|r| protected_ref || !r.protected);
    let mut out = SettingsVariables::default();
    for (i, r) in rows.iter().enumerate() {
        // later ones win: a group's reference the project replaced is not read
        if rows[i + 1..].iter().any(|later| later.key == r.key) {
            continue;
        }
        let value = state.secrets.decrypt_str(&r.value_enc)?;
        let file = r.variable_type == "file";
        if r.is_reference() {
            out.references.push(secrets::Wanted { name: r.key.clone(), reference: value, role: None, file });
        } else {
            out.values.push(Var { key: r.key.clone(), value, masked: r.masked, file });
        }
    }
    Ok(out)
}

/// Side effects of a pipeline status change: MR widgets refresh.
pub async fn on_pipeline_status(state: &AppState, pipeline: &Pipeline) {
    if let Some(mr_id) = pipeline.merge_request_id
        && let Ok(Some(mr)) = forgust_db::merge_requests::find_by_id(&state.db, mr_id).await
    {
        state.events.publish(Event::MergeRequest { project_id: pipeline.project_id, iid: mr.iid });
        crate::services::auto_merge::poke(state, pipeline.project_id, mr.iid).await;
        return;
    }
    // branch pipelines show on MRs of that branch too
    if !pipeline.tag
        && let Ok(mrs) = forgust_db::merge_requests::open_with_source(&state.db, pipeline.project_id, &pipeline.git_ref).await
    {
        for mr in mrs {
            state.events.publish(Event::MergeRequest { project_id: pipeline.project_id, iid: mr.iid });
            crate::services::auto_merge::poke(state, pipeline.project_id, mr.iid).await;
        }
    }
}

/// One CI sweep at a time, on any process (the lock of the transaction that
/// holds it).
const SWEEP_LOCK: &str = "ci-sweep";

/// Periodic CI housekeeping: fail jobs whose runner went silent, retry log
/// archiving, delete expired artifacts. Waits for a sweep already running.
pub async fn sweep(state: &AppState) -> anyhow::Result<()> {
    let mut lock = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(SWEEP_LOCK).execute(&mut *lock).await?;
    sweep_locked(state).await;
    Ok(())
}

/// The minute's sweep: skipped while the last one still runs (a slow one would
/// otherwise run alongside, and start the same scans and Renovate runs twice).
pub async fn sweep_unless_running(state: &AppState) -> anyhow::Result<()> {
    let mut lock = state.db.begin().await?;
    let free: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))").bind(SWEEP_LOCK).fetch_one(&mut *lock).await?;
    if free {
        sweep_locked(state).await;
    } else {
        tracing::info!("the last CI sweep still runs: this one is skipped");
    }
    Ok(())
}

/// The sweep's steps, each on its own: one that fails (a job that cannot
/// finish, a schedule that cannot start) logs and leaves the others to run,
/// rather than stopping them all every minute.
async fn sweep_locked(state: &AppState) {
    let silence = state.cfg.ci.stuck_timeout_secs as f64;
    match forgust_db::ci::stale_running(&state.db, silence, 600).await {
        Ok(ids) => {
            for id in ids {
                // a canceling job ends canceled; finish_job keeps whatever another
                // path (the runner's final update) recorded first
                if let Err(e) = pipeline::finish_job(state, id, "failed", Some("stuck_or_timeout_failure"), None).await {
                    tracing::warn!(build_id = id, error = %e, "silent job not failed");
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "silent jobs not looked up"),
    }
    match forgust_db::ci::unarchived_finished(&state.db, 100).await {
        Ok(ids) => {
            for id in ids {
                if let Err(e) = trace::archive(state, id).await {
                    tracing::warn!(build_id = id, error = %e, "trace archiving failed");
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "logs to archive not looked up"),
    }
    if let Err(e) = schedule::run_due(state).await {
        tracing::warn!(error = %e, "scheduled pipelines not started");
    }
    if let Err(e) = crate::services::renovate::run_due(state).await {
        tracing::warn!(error = %e, "renovate runs not started");
    }
    if let Err(e) = crate::services::scanning::run_due(state).await {
        tracing::warn!(error = %e, "security scans not started");
    }
    if let Err(e) = crate::services::ai_review::sweep(state).await {
        tracing::warn!(error = %e, "AI reviews not swept");
    }
    if let Err(e) = crate::services::smart_view::sweep(state).await {
        tracing::warn!(error = %e, "Smart View maps not swept");
    }
    // delayed jobs whose time came, environments to stop
    match forgust_db::ci::due_scheduled(&state.db).await {
        Ok(due) => {
            for (id, _) in due {
                if let Err(e) = pipeline::start_waiting(state, id).await {
                    tracing::warn!(build_id = id, error = %e, "delayed job not started");
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "delayed jobs not looked up"),
    }
    if let Err(e) = environments::sweep(state).await {
        tracing::warn!(error = %e, "environments sweep failed");
    }
    // expired artifacts: their rows go, a trigger queues their blobs
    loop {
        match forgust_db::ci::take_expired_artifacts(&state.db, 500).await {
            Ok(taken) if taken.is_empty() => break,
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "expired artifacts not deleted");
                break;
            }
        }
    }
    // Forgust runners' uploads never finished, and shared caches no one uses
    if let Err(e) = forgust_db::ci_caches::sweep_uploads(&state.db, transfers::STALE_UPLOAD_SECS).await {
        tracing::warn!(error = %e, "stale runner uploads not swept");
    }
    if let Err(e) = forgust_db::ci_caches::drop_unused(&state.db, i32::try_from(state.cfg.ci.cache_unused_days).unwrap_or(0)).await {
        tracing::warn!(error = %e, "unused caches not dropped");
    }
    // actions no pipeline used for a while leave the admin area's list
    if let Err(e) = forgust_db::ci_actions::forget_unused(&state.db).await {
        tracing::warn!(error = %e, "unused actions not forgotten");
    }
    // the registry's stale uploads, cleanup policies and garbage
    if let Err(e) = crate::registry::sweep(state).await {
        tracing::warn!(error = %e, "registry sweep failed");
    }
    if let Err(e) = crate::services::uploads::drain_deletions(state).await {
        tracing::warn!(error = %e, "deleted files not removed from storage");
    }
    // jobs made before job definitions: their spec moves to its definition,
    // a few thousand a minute (each moved row is rewritten once)
    for _ in 0..SPEC_BATCHES {
        match forgust_db::ci::move_inline_specs(&state.db, SPEC_BATCH).await {
            Ok(moved) if moved < SPEC_BATCH as u64 => break,
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "job specs not moved to their definitions");
                break;
            }
        }
    }
}

const SPEC_BATCH: i64 = 1_000;
const SPEC_BATCHES: usize = 5;
