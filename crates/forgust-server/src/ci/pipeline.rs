//! Pipelines: creation from `.forgust/workflows` and the job state machine.
//!
//! Every state change goes through [`process`], which locks the pipeline's jobs,
//! moves `created` jobs whose prerequisites are done to `pending` (or `manual`,
//! or `skipped`), enqueues pending jobs for runners, and recomputes the
//! pipeline status. It is idempotent: calling it again changes nothing.

use std::collections::HashSet;

use anyhow::Context;
use forgust_db::ci::{Build, NewBuild};

use crate::events::Event;
use crate::state::AppState;

use forgust_storage::{ZERO_OID, is_zero_oid, null_as};

/// Statuses a job or pipeline ends in.
pub fn is_complete(status: &str) -> bool {
    matches!(status, "success" | "failed" | "canceled" | "skipped")
}

/// A runner holds the job (it reports to us until it finishes).
pub fn holds_runner(status: &str) -> bool {
    matches!(status, "running" | "canceling")
}

/// Not started yet: cancelling just marks it canceled.
fn not_started(status: &str) -> bool {
    matches!(status, "created" | "pending" | "manual" | "scheduled" | "preparing" | "waiting_for_resource")
}

/// What triggered a pipeline.
pub struct Trigger<'a> {
    pub project_id: i64,
    /// Branch or tag name (without `refs/heads/` / `refs/tags/`).
    pub git_ref: &'a str,
    pub tag: bool,
    pub sha: &'a str,
    pub before_sha: &'a str,
    pub source: &'a str,
    pub user_id: Option<i64>,
    pub merge_request_id: Option<i64>,
    pub schedule_id: Option<i64>,
    /// The path of the one workflow file to run, instead of every one its
    /// event triggers.
    pub workflow: Option<&'a str>,
    /// Extra variables (web form, API, schedule), stored encrypted.
    pub variables: Vec<(String, String)>,
    /// A workflow Forgust writes itself (built-in Renovate, scanners, AI
    /// review, the Smart View), instead of the repository's workflows.
    pub config: Option<String>,
    /// The merge request was reopened: its workflows run with the
    /// `reopened` action.
    pub reopened: bool,
    /// A merge train's pipeline, for one of its cars (its jobs see
    /// `CI_MERGE_REQUEST_EVENT_TYPE=merge_train`).
    pub merge_train: bool,
    /// The pipeline whose end it is, for `on: workflow`.
    pub upstream: Option<Upstream<'a>>,
}

/// A pipeline that ended, for the workflows that start then.
pub struct Upstream<'a> {
    pub pipeline: &'a forgust_db::ci::Pipeline,
    /// `success`, `failure` or `cancelled`.
    pub conclusion: &'static str,
    /// How many pipelines started one another before the new ones.
    pub depth: i64,
    /// The pipelines it started already.
    pub started: &'a [forgust_db::ci::FollowUp],
}

/// A pipeline Forgust runs itself (built-in Renovate, security scans, AI review, SBOMs): instance
/// runners only, no project CI variables, never a ref's or commit's status (the
/// database's `is_system_source` says the same).
pub fn is_system(source: &str) -> bool {
    matches!(
        source,
        crate::services::renovate::SOURCE
            | crate::services::scanning::SOURCE
            | crate::services::ai_review::SOURCE
            | crate::services::sbom::SOURCE
    )
}

impl<'a> Trigger<'a> {
    /// A branch pipeline of `sha`: no previous commit, merge request, schedule,
    /// variables or config of Forgust's (set those that apply).
    pub fn new(project_id: i64, git_ref: &'a str, sha: &'a str, source: &'a str, user_id: Option<i64>) -> Self {
        Trigger {
            project_id,
            git_ref,
            tag: false,
            sha,
            before_sha: ZERO_OID,
            source,
            user_id,
            merge_request_id: None,
            schedule_id: None,
            workflow: None,
            variables: Vec::new(),
            config: None,
            reopened: false,
            merge_train: false,
            upstream: None,
        }
    }
}

/// Whether a protected-branch rule of the project (a protected-tag one for a tag) matches `git_ref`.
pub async fn ref_is_protected(state: &AppState, project_id: i64, git_ref: &str, tag: bool) -> anyhow::Result<bool> {
    if tag {
        let rules = forgust_db::protected_branches::tags(&state.db, project_id).await?;
        return Ok(rules.iter().any(|r| r.matches(git_ref)));
    }
    let rules = forgust_db::protected_branches::list(&state.db, project_id).await?;
    Ok(rules.iter().any(|r| r.matches(git_ref)))
}

/// Result of [`create`].
#[derive(Debug)]
pub enum Created {
    /// One pipeline per workflow the event triggered.
    Pipelines(Vec<i64>),
    /// No workflow file at this commit.
    NoConfig,
    /// No workflow runs for this event, or none could start.
    Skipped(String),
}

impl Created {
    pub fn id(&self) -> Option<i64> {
        match self {
            Created::Pipelines(ids) => ids.first().copied(),
            _ => None,
        }
    }
}

pub(crate) async fn changed_paths(
    state: &AppState,
    t: &Trigger<'_>,
    mr: Option<&forgust_db::merge_requests::MergeRequest>,
) -> anyhow::Result<Option<Vec<String>>> {
    let from = match (t.source, mr) {
        ("merge_request_event", Some(m)) => {
            let Some(target) = state.storage.resolve(t.project_id, &format!("refs/heads/{}", m.target_branch)).await? else {
                return Ok(None);
            };
            state.storage.merge_base(t.project_id, &target, t.sha).await?
        }
        ("push", _) if !is_zero_oid(t.before_sha) => Some(t.before_sha.to_string()),
        // new branches, web and scheduled pipelines: `changes` is always true
        _ => None,
    };
    let Some(from) = from else { return Ok(None) };
    let opts = forgust_storage::DiffOptions { offset: usize::MAX, limit: 1, ..Default::default() };
    // the old commit may be gone (force push): like GitLab, `changes` is then true
    let Ok(diff) = state.storage.diff(t.project_id, Some(&from), t.sha, opts).await else { return Ok(None) };
    let mut out = Vec::new();
    for f in diff.summary {
        if !f.old_path.is_empty() && f.old_path != f.new_path {
            out.push(f.old_path);
        }
        out.push(f.new_path);
    }
    Ok(Some(out))
}

/// Create the pipelines of `t`: one per workflow of `.forgust/workflows` the
/// event starts (or the one Forgust wrote, `t.config`). A commit without
/// workflows has no CI: `.gitlab-ci.yml` is an ordinary file.
pub async fn create(state: &AppState, mut t: Trigger<'_>) -> anyhow::Result<Created> {
    // no previous commit: the null id of the commit's own format (64 zeros in a SHA-256 repo)
    t.before_sha = null_as(t.before_sha, t.sha);
    if t.merge_train {
        t.variables.push(("CI_MERGE_REQUEST_EVENT_TYPE".into(), "merge_train".into()));
    }
    // Forgust's own pipelines are workflows it writes
    let workflow_files = match &t.config {
        Some(c) => vec![crate::ci::workflows::File { path: t.source.to_owned(), source: Ok(c.clone()), lost: false }],
        None => crate::ci::workflows::files(state, t.project_id, t.sha).await?,
    };
    // a schedule's own that is gone fails, it is not left out (`workflows::create`)
    if workflow_files.is_empty() && !(t.source == "schedule" && t.workflow.is_some()) {
        return Ok(Created::NoConfig);
    }
    // independent: at once
    let (settings, project, user, mr, mut protected, commit) = tokio::try_join!(
        async { Ok::<_, anyhow::Error>(forgust_db::ci::settings(&state.db, t.project_id).await?) },
        async { forgust_db::projects::find(&state.db, t.project_id).await?.context("project vanished") },
        async {
            Ok::<_, anyhow::Error>(match t.user_id {
                Some(u) => forgust_db::users::find(&state.db, u).await?,
                None => None,
            })
        },
        async {
            Ok::<_, anyhow::Error>(match t.merge_request_id {
                Some(id) => forgust_db::merge_requests::find_by_id(&state.db, id).await?,
                None => None,
            })
        },
        ref_is_protected(state, t.project_id, t.git_ref, t.tag),
        async { Ok::<_, anyhow::Error>(state.storage.commit(t.project_id, t.sha).await.ok().flatten()) },
    )?;
    // a merge request's pipeline (a train car's too: the merge of both) runs
    // code headed for the target: protected only when both ends are, and only
    // for someone who may run pipelines on the source (opening a merge request
    // from a protected branch must not buy protected secrets on demand)
    if protected && let Some(m) = &mr {
        protected = ref_is_protected(state, t.project_id, &m.target_branch, false).await?
            && match &user {
                Some(u) => crate::auth::authz::asking(crate::ci::may_run(
                    state,
                    &crate::auth::Principal::User { user: u.clone(), scopes: None },
                    &project,
                    &m.source_branch,
                    false,
                ))
                .await
                .unwrap_or(false),
                None => false,
            };
    }
    let setup = crate::ci::workflows::Setup { settings, project, user, mr, protected, commit };
    crate::ci::workflows::create(state, &t, workflow_files, setup).await
}

/// Auto-cancel of redundant pipelines, run when a pipeline for a new commit
/// starts (if the project's setting says so): older unfinished pipelines of
/// the branch (same kind, same workflow) go, unless one of their jobs has
/// started.
pub(crate) async fn auto_cancel_redundant(state: &AppState, newer: &forgust_db::ci::Pipeline) -> anyhow::Result<()> {
    for id in forgust_db::ci::redundant_pipelines(&state.db, newer).await? {
        cancel(state, id).await?;
        tracing::info!(pipeline = id, by = newer.id, "redundant pipeline canceled");
    }
    Ok(())
}

/// `1h 30m`, `90 minutes`, `3600`, `2 hours and 5 min`… GitLab's duration
/// syntax (a bare number is seconds).
pub fn parse_duration(s: &str) -> Option<i64> {
    // tokens: numbers and words; "and" and punctuation separate them
    let lower = s.to_lowercase();
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut digit = false;
    for c in lower.chars() {
        let d = c.is_ascii_digit();
        if c.is_ascii_alphanumeric() {
            if !cur.is_empty() && d != digit {
                tokens.push(std::mem::take(&mut cur));
            }
            digit = d;
            cur.push(c);
        } else if !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    let tokens: Vec<&str> = tokens.iter().map(String::as_str).filter(|t| *t != "and").collect();
    if tokens.is_empty() {
        return None;
    }
    let mut total = 0i64;
    let mut i = 0;
    while i < tokens.len() {
        let n: i64 = tokens[i].parse().ok()?;
        match tokens.get(i + 1) {
            Some(u) if u.chars().all(|c| c.is_ascii_alphabetic()) => {
                total = total.checked_add(n.checked_mul(unit_secs(u)?)?)?;
                i += 2;
            }
            _ => {
                total = total.checked_add(n)?;
                i += 1;
            }
        }
    }
    Some(total)
}

fn unit_secs(u: &str) -> Option<i64> {
    Some(match u {
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86400,
        "w" | "wk" | "week" | "weeks" => 7 * 86400,
        "mo" | "month" | "months" => 30 * 86400,
        "y" | "yr" | "year" | "years" => 365 * 86400,
        _ => return None,
    })
}

/// `pipeline` got the status `status`, stored: tell everyone.
pub(crate) async fn status_changed(state: &AppState, pipeline: &forgust_db::ci::Pipeline, status: &str) {
    crate::services::renovate::on_pipeline_finished(state, pipeline, status).await;
    crate::services::sbom::on_pipeline_finished(state, pipeline, status).await;
    crate::services::ai_review::on_pipeline_finished(state, pipeline, status).await;
    state.events.publish(Event::Pipeline { project_id: pipeline.project_id, pipeline_id: pipeline.id, status: status.to_string() });
    crate::ci::hooks::pipeline(state, pipeline.project_id, pipeline.id).await;
    crate::ci::on_pipeline_status(state, pipeline).await;
    // `refs/pipelines/<id>` keeps the commit fetchable while jobs may run
    // (a retry or a played job makes the pipeline active again)
    if crate::ci::workflows::out_of_group(status)
        && let Err(e) = Box::pin(crate::ci::workflows::group_moves_on(state, pipeline)).await
    {
        tracing::warn!(pipeline_id = pipeline.id, error = %e, "the next pipeline of the group not started");
    }
    if is_complete(status) {
        crate::services::notify::pipeline_finished(state, pipeline, status).await;
        // findings are resolved by the default branch's scans only: not a
        // tag's or a merge request's pipeline (no job queued for nothing)
        if !pipeline.tag && pipeline.merge_request_id.is_none() {
            crate::services::security::after_pipeline(state, pipeline.id, pipeline.project_id).await;
        }
        crate::ci::unpin_commit(state, pipeline.project_id, pipeline.id).await;
    } else {
        crate::ci::pin_commit(state, pipeline.project_id, pipeline.id, &pipeline.sha).await;
    }
}

/// Advance the pipeline: start jobs whose prerequisites are done, skip jobs
/// that can no longer run, and recompute the pipeline status.
pub async fn process(state: &AppState, pipeline_id: i64) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    let pipeline = forgust_db::ci::pipeline(&mut *tx, pipeline_id).await?.context("pipeline vanished")?;
    let mut builds = forgust_db::ci::lock_pipeline_builds(&mut tx, pipeline_id).await?;
    // waiting for its `concurrency` group: nothing starts until it's its turn
    // (a new pipeline, or one a retried, played or delayed job runs again)
    if pipeline.status == "waiting_for_resource" && forgust_db::ci::group_waits(&mut *tx, pipeline_id).await? {
        return Ok(());
    }
    let mut queued = false;
    let mut changed: Vec<usize> = Vec::new();

    // until nothing moves: a job that admission fails (a protected environment)
    // is finished, so the jobs that need it move on in the next round
    let mut written = 0;
    loop {
        loop {
            let mut progress = false;
            for i in 0..builds.len() {
                if builds[i].status != "created" {
                    continue;
                }
                let Some(next) = next_status(&builds, i) else { continue };
                builds[i].status = next.to_string();
                changed.push(i);
                progress = true;
            }
            if !progress {
                break;
            }
        }
        let mut refused = Vec::new();
        for &i in &changed[written..] {
            if builds[i].status == "pending" {
                let status = admit(state, &mut tx, &builds[i]).await?;
                builds[i].status = status.to_string();
                queued |= status == "pending";
                if status == "failed" {
                    refused.push(i);
                }
                continue;
            }
            let b = &builds[i];
            if b.status == "scheduled" {
                let secs = crate::ci::workflows::start_in_secs(b).unwrap_or(0) as i64;
                forgust_db::ci::set_scheduled_at(&mut *tx, b.id, Some(chrono::Utc::now() + chrono::Duration::seconds(secs))).await?;
            }
            forgust_db::ci::set_build_status(&mut *tx, b.id, &b.status, None).await?;
        }
        // before the commit: no runner may take one meanwhile
        for &i in &refused {
            for (o, status) in cancel_matrix(&mut tx, &builds, &builds[i]).await? {
                builds[o].status = status.to_string();
                if !changed.contains(&o) {
                    changed.push(o);
                }
            }
        }
        written = changed.len();
        if refused.is_empty() {
            break;
        }
    }
    let status = pipeline_status(&builds);
    let pipeline_changed = forgust_db::ci::set_pipeline_status(&mut *tx, pipeline_id, status).await?;
    if pipeline_changed {
        // a merge train car: merges when it passed, leaves when it failed
        crate::services::merge_train::after_pipeline(state, &mut tx, &pipeline, status).await?;
        crate::ci::workflows::ended(state, &mut tx, &pipeline, status).await?;
    }
    tx.commit().await?;

    for &i in &changed {
        crate::ci::hooks::announce(state, &builds[i], &builds[i].status).await;
    }
    if queued {
        state.events.publish(Event::JobsQueued { project_id: pipeline.project_id });
    }
    if pipeline_changed {
        status_changed(state, &pipeline, status).await;
    }
    for &i in &changed {
        admitted(state, &builds[i], &builds[i].status).await;
    }
    // those of a refused job's matrix: nothing else here cancels a job
    for &i in changed.iter().filter(|&&i| builds[i].status == "canceled") {
        Box::pin(crate::ci::keywords::release_resource(state, builds[i].id)).await?;
    }
    Ok(())
}

/// A job is ready to run (its prerequisites are done, or it was played or its
/// delay passed): queue it for a runner, unless its user may not deploy to
/// its protected environment (it fails), its resource group is busy (it
/// waits). Writes the status and returns it.
pub async fn admit(state: &AppState, tx: &mut sqlx::PgConnection, b: &Build) -> anyhow::Result<&'static str> {
    if !crate::ci::environments::may_deploy(state, b).await? {
        forgust_db::ci::set_build_status(&mut *tx, b.id, "failed", Some("protected_environment_failure")).await?;
        return Ok("failed");
    }
    if let Some((_, g)) = forgust_db::ci::resource_group_of(&mut *tx, b.id).await? {
        // one admission at a time into the project's resource groups (until
        // this transaction ends): two pipelines processed at once must not both
        // find the group free and both start, as two deploys of production
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("ci-resource-groups:{}", b.project_id))
            .execute(&mut *tx)
            .await?;
        if forgust_db::ci::resource_busy(&mut *tx, b.project_id, &g, b.id).await?
            || forgust_db::ci::next_waiting(&mut *tx, b.project_id, &g).await?.is_some_and(|n| n.before > Some(b.pipeline_id))
        {
            forgust_db::ci::set_build_status(&mut *tx, b.id, "waiting_for_resource", None).await?;
            return Ok("waiting_for_resource");
        }
    }
    forgust_db::ci::set_build_status(&mut *tx, b.id, "pending", None).await?;
    forgust_db::ci::enqueue(&mut *tx, b.id).await?;
    Ok("pending")
}

/// [`admit`] a job on its own, one of its pipeline's locked `builds`: when it
/// is refused, its `fail-fast` matrix stops with it, in the same transaction,
/// so that no runner takes another job of it. Returns the job's status, and
/// the canceled ones with theirs (for [`canceled`]).
async fn admit_or_stop(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    builds: &[Build],
    b: &Build,
) -> anyhow::Result<(&'static str, Vec<(Build, &'static str)>)> {
    let status = admit(state, &mut *tx, b).await?;
    let stopped = if status == "failed" { cancel_matrix(tx, builds, b).await? } else { vec![] };
    Ok((status, stopped.into_iter().map(|(i, s)| (builds[i].clone(), s)).collect()))
}

/// A job of a resource group was just admitted, with this status. With
/// `concurrency: { cancel-in-progress: true }`, cancel its group's jobs of
/// older pipelines: it waits until they have stopped, as for any job of the
/// group. One that waits while the group is free (its holder ended meanwhile,
/// or a newer job goes first) has the group passed on.
///
/// After the admission's transaction, not in it: locking the jobs of another
/// pipeline there could deadlock with that one's [`process`]. An error is
/// logged: the job then waits its turn.
async fn admitted(state: &AppState, b: &Build, status: &str) {
    if status == "pending"
        && let Err(e) = crate::ci::environments::deploys(state, b).await
    {
        tracing::warn!(job = b.id, error = %e, "a deployment not checked for the audit log");
    }
    let done = async {
        if !matches!(status, "pending" | "waiting_for_resource") {
            return Ok(());
        }
        if cancels_older(b)
            && let Some((project, group)) = forgust_db::ci::resource_group_of(&state.db, b.id).await?
        {
            for id in forgust_db::ci::older_in_resource_group(&state.db, project, &group, b.pipeline_id).await? {
                if let Some(older) = forgust_db::ci::build(&state.db, id).await?
                    && may_replace(state, b, &older).await?
                {
                    Box::pin(cancel_job(state, &older)).await?;
                }
            }
        }
        if status == "waiting_for_resource" {
            Box::pin(crate::ci::keywords::release_resource(state, b.id)).await?;
        }
        anyhow::Ok(())
    };
    if let Err(e) = done.await {
        tracing::warn!(job = b.id, error = %e, "the older jobs of its group not canceled");
    }
}

/// `concurrency: { cancel-in-progress: true }` on the job.
fn cancels_older(b: &Build) -> bool {
    crate::ci::workflows::planned_field(b, "cancel_in_progress").and_then(|c| c.as_bool()) == Some(true)
}

/// Whether a `cancel-in-progress` job may cancel this one of an older pipeline:
/// its user may ([`may_replace_pipeline`]), and it doesn't stop an environment,
/// which would stay half removed.
async fn may_replace(state: &AppState, b: &Build, older: &Build) -> anyhow::Result<bool> {
    let stops = crate::ci::environments::env_of(older).is_some_and(|e| e.action == "stop");
    Ok(!stops && may_replace_pipeline(state, b.user_id, older.pipeline_id).await?)
}

/// Whether what this user runs may cancel a pipeline (or a job of it) of its
/// `concurrency` group:
/// - they could cancel it by hand: a group's name is anyone's to write, and a
///   feature branch must not stop a protected one's deploy;
/// - it isn't a merge train's, whose car would leave the train.
pub async fn may_replace_pipeline(state: &AppState, user_id: Option<i64>, pipeline_id: i64) -> anyhow::Result<bool> {
    if forgust_db::merge_trains::of_pipeline(&state.db, pipeline_id).await?.is_some() {
        return Ok(false);
    }
    let Some(user) = user_id else { return Ok(false) };
    let Some(user) = forgust_db::users::find(&state.db, user).await? else { return Ok(false) };
    let Some(pipeline) = forgust_db::ci::pipeline(&state.db, pipeline_id).await? else { return Ok(false) };
    let Some(project) = forgust_db::projects::find(&state.db, pipeline.project_id).await? else { return Ok(false) };
    let principal = crate::auth::Principal::User { user, scopes: None };
    let may = crate::ci::may_run(state, &principal, &project, &pipeline.git_ref, pipeline.tag);
    crate::auth::authz::asking(may).await.map_err(|e| anyhow::anyhow!("{e}"))
}

/// The next attempt of `ended`, which retries itself: canceled when a
/// `cancel-in-progress` job of a newer pipeline took its group since `ended`
/// started, as that job found it ended and its next attempt not yet there.
async fn replaced(state: &AppState, ended: &Build, next: i64) -> anyhow::Result<bool> {
    let Some((project, group)) = forgust_db::ci::resource_group_of(&state.db, next).await? else { return Ok(false) };
    let Some(next) = forgust_db::ci::build(&state.db, next).await? else { return Ok(false) };
    let since = ended.started_at.unwrap_or(ended.created_at);
    for id in forgust_db::ci::newer_in_resource_group(&state.db, project, &group, ended.pipeline_id, since).await? {
        if let Some(newer) = forgust_db::ci::build(&state.db, id).await?
            && cancels_older(&newer)
            && may_replace(state, &newer, &next).await?
        {
            cancel_job(state, &next).await?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Start a job that waited (a delayed job whose time came, a job whose
/// resource group freed up) and advance its pipeline.
pub async fn start_waiting(state: &AppState, build_id: i64) -> anyhow::Result<()> {
    // a delayed job of a pipeline out of its `concurrency` group: the pipeline
    // takes its turn first (the sweep tries again until then)
    let Some(b) = forgust_db::ci::build(&state.db, build_id).await? else { return Ok(()) };
    let pipeline_id = b.pipeline_id;
    if b.status == "scheduled" && !crate::ci::workflows::rejoin_group(state, pipeline_id).await? {
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    let builds = forgust_db::ci::lock_pipeline_builds(&mut tx, pipeline_id).await?;
    let Some(b) = builds.iter().find(|b| b.id == build_id) else { return Ok(()) };
    if b.status != "scheduled" && b.status != "waiting_for_resource" {
        return Ok(());
    }
    let (status, stopped) = admit_or_stop(state, &mut tx, &builds, b).await?;
    tx.commit().await?;
    crate::ci::hooks::announce(state, b, status).await;
    admitted(state, b, status).await;
    if status == "pending" {
        state.events.publish(Event::JobsQueued { project_id: b.project_id });
    }
    if status == "failed" {
        // refused (a protected environment): its resource group goes to the
        // next job waiting for it, which would otherwise wait for good
        Box::pin(crate::ci::keywords::release_resource(state, b.id)).await?;
    }
    canceled(state, pipeline_id, &stopped).await
}

/// The job failed (and may not), or was canceled: those that need it can't run.
fn broke(b: &Build) -> bool {
    (b.status == "failed" && !b.allow_failure) || b.status == "canceled"
}

/// The names of the jobs that broke, and of those skipped because of them, from one to the next.
/// `builds` come by depth: what a job needs comes before it.
fn held_back(builds: &[Build]) -> HashSet<&str> {
    let mut out = HashSet::new();
    for b in builds {
        if broke(b) || (b.status == "skipped" && b.needs.iter().any(|n| out.contains(n.as_str()))) {
            out.insert(b.name.as_str());
        }
    }
    out
}

/// The status a `created` job moves to, or None while it must wait.
fn next_status(builds: &[Build], i: usize) -> Option<&'static str> {
    let b = &builds[i];
    let deps: Vec<&Build> = builds.iter().filter(|o| b.needs.contains(&o.name)).collect();
    // wait for every prerequisite (an optional manual job does not block)
    if !deps.iter().all(|d| is_complete(&d.status) || (d.status == "manual" && d.allow_failure)) {
        return None;
    }
    let failed = deps.iter().any(|d| broke(d));
    // skipped because of a failure before it, a job gives nothing to those after it; one that had
    // nothing to do (`when: on_failure`, when nothing failed) is in nobody's way
    let skipped_for_it = || {
        let held = held_back(builds);
        deps.iter().any(|d| held.contains(d.name.as_str()))
    };
    let held = failed || (deps.iter().any(|d| d.status == "skipped") && skipped_for_it());
    Some(match b.when_.as_str() {
        "on_success" if !held => "pending",
        "on_failure" if failed => "pending",
        "always" => "pending",
        "manual" if !held => "manual",
        "delayed" if !held => "scheduled",
        _ => "skipped",
    })
}

/// GitLab's composite status, over the latest attempt of each job.
pub fn pipeline_status<'a>(builds: impl IntoIterator<Item = &'a Build>) -> &'static str {
    let live: Vec<&Build> = builds.into_iter().filter(|b| !b.retried).collect();
    if live.is_empty() {
        return "skipped";
    }
    let has = |s: &str| live.iter().any(|b| b.status == s);
    if has("running") || has("canceling") {
        return "running";
    }
    if has("pending") || has("preparing") {
        // some finished already: the pipeline is under way
        return if live.iter().any(|b| is_complete(&b.status)) { "running" } else { "pending" };
    }
    if has("waiting_for_resource") {
        return "waiting_for_resource";
    }
    if has("created") {
        return if live.iter().any(|b| b.status == "manual" && !b.allow_failure) { "manual" } else { "created" };
    }
    if has("scheduled") {
        return "scheduled";
    }
    if live.iter().any(|b| b.status == "manual" && !b.allow_failure) {
        return "manual";
    }
    if live.iter().any(|b| b.status == "failed" && !b.allow_failure) {
        return "failed";
    }
    if has("canceled") {
        return "canceled";
    }
    if live.iter().all(|b| b.status == "skipped" || b.status == "manual") {
        return if has("manual") { "manual" } else { "skipped" };
    }
    "success"
}

/// A job's retry rules as a build keeps them, which [`should_retry`] reads:
/// the reasons, then `exit_code:N` for each exit code.
pub fn retry_rules(when: &[String], exit_codes: &[i32]) -> Vec<String> {
    when.iter().cloned().chain(exit_codes.iter().map(|c| format!("exit_code:{c}"))).collect()
}

/// GitLab's automatic retry rules: the failure reason matches `retry:when`
/// (default `always` unless `exit_codes` is set), or the exit code matches.
pub fn should_retry(rules: &[String], reason: &str, exit_code: Option<i32>) -> bool {
    let codes: Vec<i32> = rules.iter().filter_map(|r| r.strip_prefix("exit_code:")).filter_map(|c| c.parse().ok()).collect();
    let mut when: Vec<&str> = rules.iter().filter(|r| !r.starts_with("exit_code:")).map(String::as_str).collect();
    if when.is_empty() && codes.is_empty() {
        when.push("always");
    }
    when.contains(&"always") || when.contains(&reason) || exit_code.is_some_and(|c| codes.contains(&c))
}

/// Whether a job that failed this way gets another attempt by itself (`retry:`).
fn retries_itself(b: &Build, reason: Option<&str>, exit_code: Option<i32>) -> bool {
    b.attempt <= b.retry_max && should_retry(&b.retry_when, reason.unwrap_or(""), exit_code)
}

/// Cancel one locked job: not started → `canceled`; running → `canceling`
/// (the runner learns it through `Job-Status` on its next update).
async fn cancel_one(tx: &mut sqlx::PgConnection, b: &Build) -> anyhow::Result<Option<&'static str>> {
    if not_started(&b.status) {
        forgust_db::ci::dequeue(&mut *tx, b.id).await?;
        forgust_db::ci::set_build_status(&mut *tx, b.id, "canceled", None).await?;
        Ok(Some("canceled"))
    } else if b.status == "running" {
        forgust_db::ci::request_cancel(&mut *tx, b.id).await?;
        Ok(Some("canceling"))
    } else {
        Ok(None)
    }
}

/// Cancel every unfinished job of the pipeline.
pub async fn cancel(state: &AppState, pipeline_id: i64) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    let builds = forgust_db::ci::lock_pipeline_builds(&mut tx, pipeline_id).await?;
    // it no longer waits for its `concurrency` group: `process` ends it
    forgust_db::ci::stop_waiting(&mut *tx, pipeline_id).await?;
    let mut touched = Vec::new();
    for b in &builds {
        if let Some(s) = cancel_one(&mut tx, b).await? {
            touched.push((b.clone(), s));
        }
    }
    tx.commit().await?;
    canceled(state, pipeline_id, &touched).await
}

/// A blocked account's jobs stop: one running acts with its reach, one
/// waiting would never be handed to a runner (`forgust_db::ci::claim`) and
/// would hold its resource group. A job that cannot be canceled is logged, not
/// a reason to keep the account open.
pub async fn cancel_jobs_of(state: &AppState, user_id: i64) -> anyhow::Result<()> {
    for id in forgust_db::ci::live_builds_of(&state.db, user_id).await? {
        if let Some(b) = forgust_db::ci::build(&state.db, id).await?
            && let Err(e) = cancel_job(state, &b).await
        {
            tracing::warn!(user = user_id, build = id, error = %e, "a blocked user's job was not canceled");
        }
    }
    Ok(())
}

/// `failed`, one of the pipeline's locked `builds`, failed for good: with
/// `matrix: { fail-fast: true }`, cancel the other jobs of its matrix that
/// have not ended, unless its failure is allowed. A manual job nobody started
/// stays: it runs nothing, and may be what stops an environment. Returns the
/// canceled ones' indexes and new statuses.
async fn cancel_matrix(tx: &mut sqlx::PgConnection, builds: &[Build], failed: &Build) -> anyhow::Result<Vec<(usize, &'static str)>> {
    let mut out = Vec::new();
    if failed.allow_failure {
        return Ok(out);
    }
    let Some(key) = fail_fast_key(failed) else { return Ok(out) };
    for (i, o) in builds.iter().enumerate() {
        if o.id != failed.id
            && o.status != "manual"
            && !is_complete(&o.status)
            && fail_fast_key(o) == Some(key)
            && let Some(status) = cancel_one(&mut *tx, o).await?
        {
            out.push((i, status));
        }
    }
    Ok(out)
}

/// The key of a job whose matrix has `fail-fast: true`: its jobs share it.
fn fail_fast_key(b: &Build) -> Option<&str> {
    use crate::ci::workflows::planned_field;
    planned_field(b, "fail_fast")?.as_bool()?.then(|| planned_field(b, "key")?.as_str())?
}

/// A job failed for good: stop its matrix ([`cancel_matrix`]). An error is
/// logged: what comes after the job's end must go on.
///
/// Called where a job fails, not from what [`process`] finds: a canceled job
/// run again on its own must not be canceled by the failure of before.
pub async fn fail_fast(state: &AppState, b: &Build) {
    if fail_fast_key(b).is_some()
        && let Err(e) = stop_matrix(state, b).await
    {
        tracing::warn!(job = b.id, error = %e, "the other jobs of the matrix not canceled");
    }
}

async fn stop_matrix(state: &AppState, b: &Build) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    let builds = forgust_db::ci::lock_pipeline_builds(&mut tx, b.pipeline_id).await?;
    // run again meanwhile: no longer among them
    let Some(failed) = builds.iter().find(|o| o.id == b.id && o.status == "failed") else { return Ok(()) };
    let touched: Vec<_> = cancel_matrix(&mut tx, &builds, failed).await?.into_iter().map(|(i, s)| (builds[i].clone(), s)).collect();
    tx.commit().await?;
    if touched.is_empty() {
        return Ok(());
    }
    canceled(state, b.pipeline_id, &touched).await
}

/// `b` is retried by itself, and its new attempt is there: when a job of its
/// `fail-fast` matrix failed for good since `b` was made, stop the matrix
/// again, as that failure may have found `b` ended and its next attempt not
/// yet there.
async fn fail_fast_again(state: &AppState, b: &Build) {
    let Some(key) = fail_fast_key(b) else { return };
    let builds = match forgust_db::ci::builds_of_pipeline(&state.db, b.pipeline_id).await {
        Ok(builds) => builds,
        Err(e) => return tracing::warn!(job = b.id, error = %e, "the other jobs of the matrix not looked at"),
    };
    let failed = builds.iter().find(|o| {
        o.status == "failed"
            && !o.retried
            && !o.allow_failure
            && o.finished_at.is_some_and(|t| t >= b.created_at)
            // one refused, or that no user stands for, never ran: not retried
            && (matches!(o.failure_reason.as_deref(), Some("protected_environment_failure" | "runner_configuration_error"))
                || !retries_itself(o, o.failure_reason.as_deref(), o.exit_code))
            && fail_fast_key(o) == Some(key)
    });
    if let Some(o) = failed {
        fail_fast(state, o).await;
    }
}

/// Jobs were canceled (each with its new status): say so, advance their
/// pipeline, and let the next job into the resource groups they held.
async fn canceled(state: &AppState, pipeline_id: i64, touched: &[(Build, &'static str)]) -> anyhow::Result<()> {
    for (b, s) in touched {
        crate::ci::hooks::announce(state, b, s).await;
    }
    process(state, pipeline_id).await?;
    for (b, s) in touched {
        // jobs that held (or waited for) a resource group let the next one go
        if *s == "canceled" {
            Box::pin(crate::ci::keywords::release_resource(state, b.id)).await?;
        }
    }
    Ok(())
}

/// Cancel one job.
pub async fn cancel_job(state: &AppState, build: &Build) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    let Some(b) = forgust_db::ci::build_for_update(&mut tx, build.id).await? else { return Ok(()) };
    let Some(status) = cancel_one(&mut tx, &b).await? else { return Ok(()) };
    tx.commit().await?;
    canceled(state, build.pipeline_id, &[(b, status)]).await
}

/// A job ended (runner report, payload failure, stuck-job sweep): record it if
/// it is still running, apply `allow_failure:exit_codes`, end its token, archive
/// its log, then retry it (`retry:`) or advance the pipeline. Returns the
/// recorded status, or the one another path recorded first.
pub async fn finish_job(state: &AppState, id: i64, status: &str, reason: Option<&str>, exit_code: Option<i32>) -> anyhow::Result<String> {
    let mut tx = state.db.begin().await?;
    let Some(b) = forgust_db::ci::build_for_update(&mut tx, id).await? else { return Ok("failed".into()) };
    if !holds_runner(&b.status) {
        return Ok(b.status);
    }
    // a job canceled while running ends canceled, whatever the runner says
    let status = if b.status == "canceling" { "canceled" } else { status };
    let reason = if status == "failed" { Some(reason.unwrap_or("script_failure")) } else { None };
    forgust_db::ci::finish_running(&mut *tx, id, status, reason, exit_code).await?;
    if status == "failed"
        && let Some(code) = exit_code
        && crate::ci::workflows::allowed_exit_code(&b, code)
    {
        forgust_db::ci::set_allow_failure(&mut *tx, id, true).await?;
    }
    forgust_db::ci::expire_build_tokens(&mut *tx, id).await?;
    if state.secret_storage.is_some() && forgust_db::ci_job_leases::any_of(&mut *tx, id).await? {
        state.jobs.enqueue(&mut tx, crate::ci::leases::JobLeases::request()).await?;
    }
    tx.commit().await?;
    crate::ci::hooks::announce(state, &b, status).await;
    metrics::counter!("forgust_ci_jobs_finished_total", "status" => status.to_string()).increment(1);
    crate::ci::trace::archive_later(state, id);
    crate::ci::reports::after_job(state, id, b.project_id).await;
    let retrying = status == "failed" && retries_itself(&b, reason, exit_code);
    // before its resource group goes to the next job, which may be one of the
    // matrix: it must not start only to be canceled
    if status == "failed" && !retrying {
        fail_fast(state, &b).await;
    }
    crate::ci::keywords::after_job(state, &b, status).await;
    if retrying {
        let ended = forgust_db::ci::build(&state.db, id).await?.context("job vanished")?;
        let next = new_attempt(state, &ended, None).await?;
        fail_fast_again(state, &ended).await;
        let replaced = replaced(state, &ended, next).await.unwrap_or_else(|e| {
            tracing::warn!(job = next, error = %e, "the newer jobs of its group not looked at");
            false
        });
        // a canceled one moved its pipeline on already
        if !replaced {
            run_again(state, b.pipeline_id, Turn::Wait).await?;
        }
    } else {
        process(state, b.pipeline_id).await?;
    }
    Ok(status.to_string())
}

/// Run a pipeline's failed and canceled jobs again, or else start the workflows that follow it
/// and could not be: how many (1 for those).
pub async fn retry_failed(state: &AppState, pipeline_id: i64, user_id: Option<i64>) -> anyhow::Result<usize> {
    let mut retried = 0;
    let mut result = Ok(());
    // every new attempt first, then the pipeline moves on once: a job refused
    // at once finds the others of its `fail-fast` matrix there to cancel
    for b in forgust_db::ci::builds_of_pipeline(&state.db, pipeline_id).await? {
        if !b.retried && matches!(b.status.as_str(), "failed" | "canceled") {
            if let Err(e) = new_attempt(state, &b, user_id).await {
                result = Err(e);
                break;
            }
            retried += 1;
        }
    }
    // those made run, even when one could not be
    if retried > 0 {
        run_again(state, pipeline_id, Turn::Wait).await?;
    } else if result.is_ok() && crate::ci::workflows::follow_up_again(state, pipeline_id).await? {
        retried = 1;
    }
    result.map(|()| retried)
}

/// Whether a played or retried job's pipeline, out of its `concurrency`
/// group (it ended, or only a manual job was left to it), takes its turn in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// It waits while another pipeline of the group runs, as a new one does.
    Wait,
    /// It runs now: an environment's stop job, which a new pipeline replacing
    /// the waiting one would cancel, the environment left `stopping`.
    Now,
}

/// Run a job again as a new attempt (the old one stays, marked retried).
pub async fn retry_job(state: &AppState, build: &Build, user_id: Option<i64>, turn: Turn) -> anyhow::Result<i64> {
    let id = new_attempt(state, build, user_id).await?;
    run_again(state, build.pipeline_id, turn).await?;
    Ok(id)
}

/// A pipeline got new attempts of its jobs: it takes its turn and moves on.
async fn run_again(state: &AppState, pipeline_id: i64, turn: Turn) -> anyhow::Result<()> {
    // `process` leaves it be while it waits for its turn
    if turn == Turn::Wait {
        crate::ci::workflows::rejoin_group(state, pipeline_id).await?;
    }
    process(state, pipeline_id).await
}

/// A new attempt of a finished job, `created` until its pipeline moves on ([`run_again`]).
async fn new_attempt(state: &AppState, build: &Build, user_id: Option<i64>) -> anyhow::Result<i64> {
    // the job's definition first, on its own: inside the transaction, adding it
    // could deadlock with a pipeline adding the same one (`add_job_definition`)
    forgust_db::ci::add_job_definition(&state.db, build.project_id, &build.spec).await?;
    let mut tx = state.db.begin().await?;
    let b = forgust_db::ci::build_for_update(&mut tx, build.id).await?.context("job vanished")?;
    anyhow::ensure!(is_complete(&b.status) && !b.retried, "only finished jobs can be retried");
    // a job from before workflows has nothing a runner can run
    let planned = crate::ci::workflows::planned_job(&b).context("this job is from before workflows: it can't run again")?;
    forgust_db::ci::mark_retried(&mut tx, b.id).await?;
    let resource_group = forgust_db::ci::resource_group_of(&mut *tx, b.id).await?.map(|(_, g)| g);
    // a built-in Renovate job runs as its bot, a scanner as who turned it
    // on, whoever retries it (ADR-0023, ADR-0024)
    let pipeline = forgust_db::ci::pipeline(&mut *tx, b.pipeline_id).await?.context("pipeline vanished")?;
    let system = is_system(&pipeline.source);
    let user_id = if system { b.user_id } else { user_id.or(b.user_id) };
    let id = forgust_db::ci::insert_build(
        &mut *tx,
        NewBuild {
            pipeline_id: b.pipeline_id,
            project_id: b.project_id,
            name: &b.name,
            depth: b.depth,
            status: "created",
            // a manual job that was played runs again; one never played stays manual
            when_: if b.when_ == "manual" && b.queued_at.is_some() { "on_success" } else { &b.when_ },
            // as planned: `allow_failure:exit_codes` decides per attempt, so what
            // the last attempt's exit code set does not carry over
            allow_failure: planned.allow_failure == forgust_workflows::model::AllowFailure::Yes,
            needs: &b.needs,
            spec: &b.spec,
            retry_max: b.retry_max,
            retry_when: &b.retry_when,
            attempt: b.attempt + 1,
            tags: &b.tags,
            host: planned.image.is_none(),
            timeout_secs: b.timeout_secs,
            user_id,
            resource_group: resource_group.as_deref(),
        },
    )
    .await?;
    if let Some(env) = &planned.environment {
        let project = forgust_db::projects::find(&mut *tx, b.project_id).await?.context("project vanished")?;
        crate::ci::environments::on_job_created(
            &mut tx,
            &project,
            id,
            env,
            &pipeline.git_ref,
            pipeline.tag,
            &pipeline.sha,
            user_id.or(b.user_id),
        )
        .await?;
    }
    // jobs that were skipped because this one failed get another chance
    reset_downstream(&mut tx, b.pipeline_id, &b).await?;
    tx.commit().await?;
    Ok(id)
}

/// After a retry, skipped jobs that depend on the retried one go back to `created`.
async fn reset_downstream(tx: &mut sqlx::PgConnection, pipeline_id: i64, retried: &Build) -> anyhow::Result<()> {
    let builds = forgust_db::ci::lock_pipeline_builds(tx, pipeline_id).await?;
    let mut affected: HashSet<String> = HashSet::from([retried.name.clone()]);
    // transitive: jobs that need an affected job
    loop {
        let before = affected.len();
        for b in &builds {
            if b.needs.iter().any(|x| affected.contains(x)) {
                affected.insert(b.name.clone());
            }
        }
        if affected.len() == before {
            break;
        }
    }
    for b in &builds {
        if b.id != retried.id && affected.contains(&b.name) && b.status == "skipped" {
            forgust_db::ci::set_build_status(&mut *tx, b.id, "created", None).await?;
        }
    }
    Ok(())
}

/// Start a manual job.
pub async fn play_job(state: &AppState, build: &Build, user_id: Option<i64>, turn: Turn) -> anyhow::Result<()> {
    let playable = |s: &str| s == "manual" || s == "scheduled";
    anyhow::ensure!(playable(&build.status), "only manual and delayed jobs can be started");
    // its pipeline may wait for its turn in its `concurrency` group: the job
    // starts with it
    let may_start = turn == Turn::Now || crate::ci::workflows::rejoin_group(state, build.pipeline_id).await?;
    let mut tx = state.db.begin().await?;
    // all of them, in the order `process` locks them: one may stop its matrix
    let builds = forgust_db::ci::lock_pipeline_builds(&mut tx, build.pipeline_id).await?;
    let mut b = builds.iter().find(|b| b.id == build.id).context("job vanished")?.clone();
    if !playable(&b.status) {
        // played twice at once: the pipeline that rejoined its group gets its
        // status back from its jobs
        drop(tx);
        process(state, b.pipeline_id).await?;
        anyhow::bail!("only manual and delayed jobs can be started");
    }
    if let Some(u) = user_id {
        forgust_db::ci::set_build_user(&mut *tx, b.id, u).await?;
        b.user_id = Some(u);
    }
    let (status, stopped) = if may_start {
        admit_or_stop(state, &mut tx, &builds, &b).await?
    } else {
        forgust_db::ci::play_later(&mut *tx, b.id).await?;
        ("created", vec![])
    };
    tx.commit().await?;
    crate::ci::hooks::announce(state, &b, status).await;
    if status == "pending" {
        state.events.publish(Event::JobsQueued { project_id: b.project_id });
    }
    admitted(state, &b, status).await;
    canceled(state, b.pipeline_id, &stopped).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_rules_follow_gitlab() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(should_retry(&[], "script_failure", Some(1)), "max alone: always");
        assert!(should_retry(&s(&["runner_system_failure"]), "runner_system_failure", None));
        assert!(!should_retry(&s(&["runner_system_failure"]), "script_failure", Some(1)));
        assert!(should_retry(&s(&["exit_code:137"]), "script_failure", Some(137)));
        assert!(!should_retry(&s(&["exit_code:137"]), "script_failure", Some(1)), "exit_codes alone: no default always");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("3600"), Some(3600));
        assert_eq!(parse_duration("1h 30m"), Some(5400));
        assert_eq!(parse_duration("1h30m"), Some(5400));
        assert_eq!(parse_duration("2 hours"), Some(7200));
        assert_eq!(parse_duration("1 day and 2 hours"), Some(93600));
        assert_eq!(parse_duration("1 week"), Some(604800));
        assert_eq!(parse_duration("never"), None);
    }
}
