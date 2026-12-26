//! Pipelines from `.forgust/workflows`, for Forgust runners.
//!
//! Each workflow the event triggers becomes a pipeline of its own. A file that doesn't read, or
//! a workflow that doesn't plan, still makes a failed pipeline that says why.

use std::collections::{HashMap, HashSet};

use anyhow::Context as _;
use forgust_db::ci::ProjectCiSettings as Settings;
use forgust_db::ci::{Build, NewBuild, NewPipeline};
use forgust_db::merge_requests::MergeRequest;
use forgust_db::projects::Project;
use forgust_db::users::User;
use forgust_runner_protocol::job::PinKind;
use forgust_storage::CommitInfo;
use forgust_workflows::model::{AllowFailure, JobWhen, MergeRequestAction};
use forgust_workflows::refs::ActionRef;
use forgust_workflows::{Event, GitRef, PlannedJob, Workflow};
use serde::Deserialize as _;

use crate::ci::pipeline::{Created, Trigger};
use crate::events::Event as AppEvent;
use crate::state::AppState;

/// Where a workflow job sits in `ci_builds.spec`.
const SPEC_KEY: &str = "forgust_workflow";
/// Largest workflow file read.
const MAX_FILE: usize = 512 * 1024;
/// Most workflow files read from one commit.
const MAX_FILES: usize = 50;

/// The planned job of a build (None only for a spec that no longer reads).
pub fn planned_job(b: &Build) -> Option<PlannedJob> {
    b.spec.get(SPEC_KEY).and_then(|v| PlannedJob::deserialize(v).ok())
}

/// A planned job as its definition holds it: its checkouts name no commit, clone URL or forge
/// (filled in by [`runner_job`]), so the jobs of a workflow share their definitions from commit
/// to commit, and one that runs after the project moved or the forge's URL changed clones from
/// where the project is and sends its token only there.
fn as_definition(job: &PlannedJob) -> PlannedJob {
    let mut job = job.clone();
    for c in checkouts(&mut job.steps) {
        c.sha.clear();
        c.git_ref.clear();
        c.url.clear();
        c.base = None;
    }
    job
}

fn checkouts(steps: &mut [forgust_runner_protocol::job::Step]) -> impl Iterator<Item = &mut forgust_runner_protocol::job::Checkout> {
    steps.iter_mut().filter_map(|s| match &mut s.kind {
        forgust_runner_protocol::job::StepKind::Checkout(c) => Some(c),
        _ => None,
    })
}

/// What the step `id` of a job of this spec is called.
pub fn step_name<'a>(spec: &'a serde_json::Value, id: &str) -> Option<&'a str> {
    let steps = spec.get(SPEC_KEY)?.get("steps")?.as_array()?;
    steps.iter().find(|s| s.get("id").and_then(|i| i.as_str()) == Some(id))?.get("name")?.as_str()
}

/// One field of a build's planned job, read without the rest (job lists
/// read a few fields of every job).
pub fn planned_field<'a>(b: &'a Build, field: &str) -> Option<&'a serde_json::Value> {
    b.spec.get(SPEC_KEY)?.get(field)
}

/// A workflow file at the commit: its path and its text (or why it can't be read).
pub struct File {
    pub path: String,
    pub source: Result<String, String>,
    /// The storage failed to give it: it may read the next time.
    pub lost: bool,
}

fn too_large() -> String {
    format!("larger than {} KiB", MAX_FILE / 1024)
}

impl File {
    pub fn new(path: String, text: String) -> Self {
        Self { path, source: if text.len() > MAX_FILE { Err(too_large()) } else { Ok(text) }, lost: false }
    }

    /// Its path and its workflow, or why it does not read; `builtin`: one Forgust writes itself.
    fn read(self, builtin: bool) -> (String, Result<Workflow, Unread>) {
        let parse = if builtin { forgust_workflows::parse_builtin } else { forgust_workflows::parse };
        let wf = match self.source {
            Ok(src) => {
                parse(&src, &self.path).map_err(|e| Unread { name: forgust_workflows::name_of(&src, &self.path), error: e.to_string() })
            }
            Err(why) => Err(Unread::new(&self.path, format!("{}: {why}", self.path))),
        };
        (self.path, wf)
    }
}

/// A workflow file that doesn't read: its pipeline fails.
struct Unread {
    /// What the file calls it, as far as that can be read.
    name: String,
    error: String,
}

impl Unread {
    fn new(path: &str, error: String) -> Self {
        Self { name: forgust_workflows::name_of("", path), error }
    }
}

/// The commit's workflow files, by name; empty when it has none (no
/// `.forgust/workflows`, or one that isn't a directory: a file, a submodule).
pub async fn files(state: &AppState, project_id: i64, sha: &str) -> anyhow::Result<Vec<File>> {
    use forgust_storage::StorageError;
    let entries = match state.storage.tree(project_id, sha, forgust_workflows::DIR).await {
        Ok(e) => e,
        Err(StorageError::PathNotFound(_) | StorageError::Invalid(_)) => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut paths: Vec<String> = entries
        .into_iter()
        .filter(|e| matches!(e.kind, forgust_storage::EntryKind::Blob | forgust_storage::EntryKind::Executable))
        .map(|e| format!("{}/{}", forgust_workflows::DIR, e.name))
        .filter(|p| forgust_workflows::is_workflow_path(p))
        .collect();
    paths.sort();
    let mut out = Vec::with_capacity(paths.len().min(MAX_FILES));
    for path in paths.into_iter().take(MAX_FILES) {
        let mut lost = false;
        let source = match state.storage.blob(project_id, sha, &path, MAX_FILE).await {
            Ok(b) if b.truncated => Err(too_large()),
            Ok(b) => String::from_utf8(b.data).map_err(|_| "not UTF-8".to_owned()),
            // that file's pipeline fails and says why; the others still run
            Err(e) => {
                lost = true;
                Err(format!("can't be read: {e}"))
            }
        };
        out.push(File { path, source, lost });
    }
    Ok(out)
}

/// An error when the storage failed to give one of them: for what can't go on without it.
fn all_given(files: &[File]) -> anyhow::Result<()> {
    match files.iter().find(|f| f.lost) {
        Some(File { path, source: Err(why), .. }) => anyhow::bail!("{path}: {why}"),
        _ => Ok(()),
    }
}

/// The jobs each of the commit's workflow files defines, by their keys: none of a file that does not
/// read.
pub async fn defined(state: &AppState, project_id: i64, sha: &str) -> anyhow::Result<HashMap<String, Option<HashSet<String>>>> {
    let keys = |f: &File| {
        let wf = forgust_workflows::parse(f.source.as_ref().ok()?, &f.path).ok()?;
        Some(wf.jobs.into_keys().collect())
    };
    Ok(files(state, project_id, sha).await?.into_iter().map(|f| (f.path.clone(), keys(&f))).collect())
}

/// The commit's workflow files that Run pipeline runs (`on: manual`), and
/// those that do not read, which it fails on: their paths and what they hold.
pub async fn manual(state: &AppState, project_id: i64, sha: &str) -> anyhow::Result<Vec<(String, Result<Workflow, String>)>> {
    let read = files(state, project_id, sha).await?.into_iter().map(|f| f.read(false)).map(|(path, wf)| (path, wf.map_err(|u| u.error)));
    Ok(read.filter(|(_, wf)| wf.as_ref().map_or(true, |wf| wf.on.manual.is_some())).collect())
}

/// A workflow file, checked before it runs.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct LintedWorkflow {
    /// Its file, e.g. `.forgust/workflows/ci.yml`.
    pub file: String,
    /// The workflow's name; null when the file can't be read.
    pub name: Option<String>,
    /// Why its pipelines would fail; none for a valid workflow.
    pub errors: Vec<WorkflowProblem>,
    /// What is valid, but does not do what it seems to.
    pub warnings: Vec<WorkflowProblem>,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct WorkflowProblem {
    /// From 1.
    pub line: usize,
    /// From 1.
    pub column: usize,
    /// Where in the document, e.g. `jobs.test.steps[0]`; empty for the whole file.
    pub path: String,
    pub message: String,
}

impl WorkflowProblem {
    fn new(pos: forgust_workflows::Pos, path: impl Into<String>, message: String) -> Self {
        Self { line: pos.line, column: pos.col, path: path.into(), message }
    }
}

/// Checks workflow files as they are read when a pipeline is created, each
/// beside the others. What depends on the event, the variables or the
/// commit's files is only known then.
pub fn lint(files: &[File]) -> Vec<LintedWorkflow> {
    let read: Vec<(String, Result<Workflow, Vec<WorkflowProblem>>)> = files
        .iter()
        .map(|f| {
            let wf = match &f.source {
                Err(why) => Err(vec![WorkflowProblem::new(forgust_workflows::Pos::START, "", why.clone())]),
                Ok(src) => forgust_workflows::parse(src, &f.path)
                    .map_err(|e| e.0.into_iter().map(|e| WorkflowProblem::new(e.pos, e.path.as_str(), e.said())).collect()),
            };
            (f.path.clone(), wf)
        })
        .collect();
    let names: HashSet<String> = read.iter().filter_map(|(_, wf)| Some(wf.as_ref().ok()?.name.clone())).collect();
    // one that doesn't read may be the one that is named
    let all_read = read.iter().all(|(_, wf)| wf.is_ok());
    read.into_iter()
        .map(|(file, wf)| match wf {
            Err(errors) => LintedWorkflow { file, name: None, errors, warnings: vec![] },
            Ok(wf) => {
                let follows = wf.on.workflow.iter().flat_map(|f| f.workflows.iter().map(|w| (f.pos, w)));
                let unknown = follows.filter(|(_, w)| all_read && !names.contains(*w)).map(|(pos, w)| {
                    let message = format!("no workflow is named `{w}` here: its end never starts this one");
                    WorkflowProblem::new(pos, "on.workflow", message)
                });
                LintedWorkflow { file, warnings: unknown.collect(), name: Some(wf.name), errors: vec![] }
            }
        })
        .collect()
}

/// What [`create`] needs that [`crate::ci::pipeline::create`] already loaded.
pub struct Setup {
    pub settings: Settings,
    pub project: Project,
    pub user: Option<User>,
    pub mr: Option<MergeRequest>,
    pub protected: bool,
    pub commit: Option<CommitInfo>,
}

fn git_ref(t: &Trigger<'_>) -> GitRef {
    if t.tag { GitRef::Tag(t.git_ref.into()) } else { GitRef::Branch(t.git_ref.into()) }
}

/// The event a trigger is, for `on:`; or why workflows don't run for it.
/// `cron`: the line of the workflow file's schedule that started it, if any.
async fn event(
    state: &AppState,
    t: &Trigger<'_>,
    mr: Option<&MergeRequest>,
    cron: Option<String>,
) -> anyhow::Result<Result<Event, String>> {
    if t.config.is_some() {
        // Forgust's own: started by the server, for a merge request's head or a ref
        return Ok(Ok(match mr {
            Some(mr) => Event::MergeRequest { target_branch: mr.target_branch.clone(), action: MergeRequestAction::Updated, changed: None },
            None => Event::Push { git_ref: git_ref(t), changed: None },
        }));
    }
    Ok(Ok(match event_name(t.source, t.tag) {
        Some("push" | "tag") => Event::Push { git_ref: git_ref(t), changed: None },
        Some("merge_request") => {
            let Some(mr) = mr else { return Ok(Err("the merge request is gone".into())) };
            let action = if t.reopened {
                MergeRequestAction::Reopened
            } else if forgust_db::ci::mr_has_pipeline(&state.db, mr.id).await? {
                MergeRequestAction::Updated
            } else {
                MergeRequestAction::Opened
            };
            Event::MergeRequest { target_branch: mr.target_branch.clone(), action, changed: None }
        }
        Some("manual") => Event::Manual,
        Some("api") => Event::Api,
        // a file's schedule runs its workflow; one made in the UI is
        // pressing Run on a timer: the `on: manual` workflows
        Some("schedule") => match cron {
            Some(cron) => Event::Schedule { cron },
            None => Event::Manual,
        },
        Some("workflow") => match &t.upstream {
            Some(u) => Event::Workflow { name: u.pipeline.workflow.clone(), conclusion: u.conclusion.to_owned() },
            None => return Ok(Err("the pipeline it follows is gone".into())),
        },
        _ => return Ok(Err(format!("`{}` pipelines don't run workflows", t.source))),
    }))
}

/// The workflow file and cron line of the schedule that started `t`, when
/// a workflow file declares it.
async fn schedule_of(state: &AppState, t: &Trigger<'_>) -> anyhow::Result<Option<(String, String)>> {
    let Some(id) = t.schedule_id else { return Ok(None) };
    let s = forgust_db::ci::schedule(&state.db, t.project_id, id).await?;
    Ok(s.and_then(|s| s.workflow_file.map(|f| (f, s.cron))))
}

/// Keep the project's file schedules in step with the workflow files of its
/// default branch at `sha` (`git_ref`): a new cron line is a schedule run as
/// whoever pushed it (`pusher`), one gone is removed, the others stay as
/// they were (their owner too).
pub async fn sync_schedules(state: &AppState, project_id: i64, git_ref: &str, sha: &str, pusher: Option<i64>) -> anyhow::Result<()> {
    let mut wanted: Vec<(String, String, String, String)> = Vec::new();
    let files = files(state, project_id, sha).await?;
    // its schedules would be taken for gone
    all_given(&files)?;
    for f in files {
        let Ok(src) = &f.source else { continue };
        // a file that doesn't read keeps no schedule (its pipeline says why)
        let Ok(wf) = forgust_workflows::parse(src, &f.path) else { continue };
        for c in &wf.on.schedule {
            if crate::ci::schedule::validate(&c.cron, &c.timezone).is_ok() {
                wanted.push((f.path.clone(), c.cron.clone(), c.timezone.clone(), wf.name.clone()));
            }
        }
    }
    let have = forgust_db::ci::file_schedules(&state.db, project_id).await?;
    let same = |h: &forgust_db::ci::FileSchedule, (f, c, z): (&String, &String, &String)| &h.file == f && &h.cron == c && &h.timezone == z;
    let gone: Vec<i64> = have.iter().filter(|h| !wanted.iter().any(|(f, c, z, _)| same(h, (f, c, z)))).map(|h| h.id).collect();
    let moved = have.iter().any(|h| h.git_ref != git_ref);
    let to_write = pusher.is_some() && wanted.iter().any(|(f, c, z, _)| have.iter().find(|h| same(h, (f, c, z))).is_none_or(|h| !h.active));
    // most pushes change none of them
    if gone.is_empty() && !moved && !to_write {
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    forgust_db::ci::delete_schedules(&mut *tx, project_id, &gone).await?;
    if moved {
        forgust_db::ci::move_file_schedules(&mut *tx, project_id, git_ref).await?;
    }
    if let Some(owner) = pusher {
        let now = chrono::Utc::now();
        for (file, cron, tz, name) in &wanted {
            let next = crate::ci::schedule::next_run(cron, tz, now);
            match have.iter().find(|h| same(h, (file, cron, tz))) {
                // turned off (its owner could no longer run it): on again, as whoever pushed now
                Some(h) if !h.active => forgust_db::ci::revive_schedule(&mut *tx, h.id, owner, next).await?,
                Some(_) => {}
                None => forgust_db::ci::create_file_schedule(&mut *tx, project_id, owner, file, name, git_ref, cron, tz, next).await?,
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

/// The event (by [`Event::name`], `on:`'s name) a pipeline of `source` runs
/// for; None for a source workflows don't run for.
fn event_name(source: &str, tag: bool) -> Option<&'static str> {
    Some(match source {
        "push" if tag => "tag",
        "push" => "push",
        "merge_request_event" => "merge_request",
        "web" => "manual",
        "api" => "api",
        "schedule" => "schedule",
        "workflow" => "workflow",
        _ => return None,
    })
}

/// Whether a filter of the workflow or of one of its jobs needs the changed files.
fn uses_paths(wf: &Workflow, event: &Event) -> bool {
    let filters = |paths: &Option<Vec<String>>, ignore: &Option<Vec<String>>| paths.is_some() || ignore.is_some();
    let workflow = match event {
        Event::Push { git_ref: GitRef::Branch(_), .. } => wf.on.push.as_ref().is_some_and(|f| filters(&f.paths, &f.paths_ignore)),
        Event::MergeRequest { .. } => wf.on.merge_request.as_ref().is_some_and(|f| filters(&f.paths, &f.paths_ignore)),
        _ => return false,
    };
    workflow || wf.jobs.values().any(|j| filters(&j.paths, &j.paths_ignore))
}

/// The pipelines of the triggered workflows. Forgust's own (`t.config`): its
/// one workflow, whatever its `on:`, without the project's variables.
pub async fn create(state: &AppState, t: &Trigger<'_>, files: Vec<File>, s: Setup) -> anyhow::Result<Created> {
    let builtin = t.config.is_some();
    // what makes a pipeline Forgust's own once stored (no project variables,
    // its own caches, the reports trusted) is its source: the two agree
    anyhow::ensure!(
        builtin == crate::ci::pipeline::is_system(t.source),
        "a `{}` pipeline with Forgust's own workflow, or the reverse",
        t.source
    );
    // `[skip ci]` in the commit's message: no pipeline for its push or merge
    // request (a merge train's car still needs its own)
    if of_new_commits(t) && s.commit.as_ref().is_some_and(commit_skips_ci) {
        return Ok(Created::Skipped("its commit message says [skip ci]".into()));
    }
    // a file's schedule starts its own workflow, not another with the same line
    let schedule = schedule_of(state, t).await?;
    let mut event = match event(state, t, s.mr.as_ref(), schedule.as_ref().map(|(_, cron)| cron.clone())).await? {
        Ok(e) => e,
        Err(why) => return Ok(Created::Skipped(why)),
    };

    // left out, it would never start, and what waits for it go on without it: tried again
    if t.upstream.is_some() {
        all_given(&files)?;
    }
    // read every file; the broken ones become failed pipelines
    let mut read: Vec<(String, Result<Workflow, Unread>)> = files.into_iter().map(|f| f.read(builtin)).collect();
    // the workflows others start after
    let mut followed: HashSet<String> = HashSet::new();
    if !builtin && t.upstream.as_ref().map_or(0, |u| u.depth) < MAX_FOLLOW_UPS {
        let filters = read.iter().filter_map(|(_, wf)| wf.as_ref().ok()?.on.workflow.as_ref());
        followed.extend(filters.flat_map(|f| f.workflows.iter().cloned()));
    }
    if let Some((file, _)) = &schedule {
        read.retain(|(path, _)| path == file);
    }
    if let Some(file) = t.workflow {
        read.retain(|(path, _)| path == file);
    }
    if let Some(u) = &t.upstream {
        // a broken file was said by the pipelines of the commit's first event
        // (one that was made and never started, the server failing then, is taken up below)
        read.retain(|(path, wf)| wf.is_ok() && !u.started.iter().any(|f| f.workflow_file == *path && f.status != "created"));
        if !read.iter().any(|(_, wf)| wf.as_ref().is_ok_and(|wf| wf.triggered_by(&event))) {
            return Ok(Created::Skipped("no workflow starts after it".into()));
        }
    }
    // the one a schedule runs, gone since: said at each tick, as a file that doesn't read
    if t.source == "schedule"
        && let Some(file) = t.workflow
        && !read.iter().any(|(_, wf)| wf.as_ref().map_or(true, |wf| wf.triggered_by(&event)))
    {
        let gone = format!("{file}: the schedule's workflow is gone, or no longer runs by hand");
        read = vec![(file.to_owned(), Err(Unread::new(file, gone)))];
    }
    if read.iter().any(|(_, wf)| wf.as_ref().is_ok_and(|w| uses_paths(w, &event))) {
        let changed = crate::ci::pipeline::changed_paths(state, t, s.mr.as_ref()).await?;
        match &mut event {
            Event::Push { changed: c, .. } | Event::MergeRequest { changed: c, .. } => *c = changed,
            _ => {}
        }
    }

    // what the jobs' `exists:` look through
    let looks = |wf: &Workflow| wf.triggered_by(&event) && wf.jobs.values().any(|j| j.exists.is_some());
    let files = if read.iter().any(|(_, wf)| wf.as_ref().is_ok_and(looks)) {
        let (paths, more) = state.storage.list_paths(s.project.id, t.sha, crate::ci::MAX_REPO_PATHS).await?;
        if more { Err(format!("the commit has more than {} files", crate::ci::MAX_REPO_PATHS)) } else { Ok(paths.into()) }
    } else {
        Err("the commit's files were not listed".into())
    };

    // built-in Renovate and scanners (ADR-0023, ADR-0024): none of the
    // project's, groups' or instance's variables
    let settings_vars = if builtin { Default::default() } else { crate::ci::settings_variables(state, &s.project, s.protected).await? };
    // to pin functions from private registries (the run's own variables win)
    let docker_auth = t
        .variables
        .iter()
        .rev()
        .find(|(k, _)| k == "DOCKER_AUTH_CONFIG")
        .map(|(_, v)| v.clone())
        .or_else(|| settings_vars.values.iter().rev().find(|v| v.key == "DOCKER_AUTH_CONFIG").map(|v| v.value.clone()));
    let mut pinner = Pinner::new(state, s.user.as_ref(), docker_auth.as_deref());
    let unread_vars: std::collections::BTreeSet<String> = settings_vars.references.into_iter().map(|w| w.name).collect();
    // only a job can read it there, and there is none yet
    let auth_unread = docker_auth.is_none() && unread_vars.contains("DOCKER_AUTH_CONFIG");
    let vars = settings_vars.values.into_iter().filter(|v| !v.masked && !v.file).map(|v| (v.key, v.value)).collect();
    let ctx = forgust_workflows::Context {
        event: event.clone(),
        git_ref: git_ref(t),
        sha: t.sha.to_owned(),
        repository: s.project.full_path.clone(),
        server_url: state.cfg.server.external_url.trim_end_matches('/').to_owned(),
        clone_url: state.cfg.http_clone_url(&s.project.full_path),
        actor: s.user.as_ref().map(|u| u.username.clone()).unwrap_or_default(),
        vars,
        unread_vars,
        inputs: Default::default(),
        base_ref: s.mr.as_ref().map(|m| m.target_branch.clone()),
        head_ref: s.mr.as_ref().map(|m| m.source_branch.clone()),
        runs_on_images: state.cfg.ci.runs_on_images.clone(),
        files,
    };

    let mut ids = Vec::new();
    for (path, wf) in read {
        let mut concurrency = None;
        let (name, planned) = match wf {
            Err(u) => (u.name, Err(u.error)),
            Ok(wf) => {
                if !builtin && !wf.triggered_by(&event) {
                    continue;
                }
                // a schedule that runs every manual workflow leaves out those it doesn't give
                // every required input: they would fail at each tick
                if t.source == "schedule"
                    && t.workflow.is_none()
                    && event == Event::Manual
                    && wf.on.manual.as_ref().is_some_and(|m| {
                        m.inputs.iter().any(|(k, i)| i.required && i.default.is_none() && !t.variables.iter().any(|(n, _)| n == k))
                    })
                {
                    continue;
                }
                let wf_ctx = with_inputs(&ctx, &wf, t);
                let planned = forgust_workflows::plan::concurrency(&wf, &wf_ctx)
                    .map(|c| concurrency = c)
                    .and_then(|()| forgust_workflows::plan(&wf, &wf_ctx))
                    .map_err(|e| e.to_string());
                if matches!(&planned, Ok(jobs) if jobs.is_empty()) {
                    // its `if:`, or every job's, was false: nothing to run
                    continue;
                }
                let planned =
                    planned.and_then(|jobs| crate::ci::secrets::check(state, &jobs).map(|()| jobs).map_err(|e| format!("{path}: {e}")));
                let planned = match planned {
                    Ok(mut jobs) => match pinner.pin(&mut jobs).await? {
                        Ok(()) => Ok(jobs),
                        Err(e) if auth_unread => Err(format!(
                            "{path}: {e} (asked without DOCKER_AUTH_CONFIG: it is in the secret storage, which only jobs read; functions of private registries need its value in the CI/CD settings)"
                        )),
                        Err(e) => Err(format!("{path}: {e}")),
                    },
                    Err(e) => Err(e),
                };
                (wf.name.clone(), planned)
            }
        };
        let made = t.upstream.as_ref().and_then(|u| u.started.iter().find(|f| f.workflow_file == path));
        let grouped = concurrency.is_some() || planned.as_ref().is_ok_and(|jobs| jobs.iter().any(|j| j.resource_group.is_some()));
        // Forgust's own workflow is no file of the repository
        let file = if builtin { "" } else { path.as_str() };
        let id = match made {
            Some(f) => f.id,
            None => match insert(state, t, &s, (&name, file), followed.contains(&name), grouped, planned).await? {
                Some(id) => id,
                None => continue,
            },
        };
        // at once: a later insert that fails must not leave this one unstarted
        after_insert(state, &s.settings, t, id, concurrency).await?;
        ids.push(id);
    }
    if ids.is_empty() {
        return Ok(Created::Skipped(format!(
            "no workflow in {} runs for this {} (see their `on:` and `if:`)",
            forgust_workflows::DIR,
            event.name()
        )));
    }
    Ok(Created::Pipelines(ids))
}

/// Pins the functions planned jobs pull from registries to digests, in
/// their steps (so a retry runs the same code), for the workflows of one
/// push: each reference is asked once. Ours is read from its database, for
/// what the pipeline's user may pull; another registry is asked (a HEAD of
/// the manifest).
struct Pinner<'a> {
    state: &'a AppState,
    user: Option<&'a User>,
    credentials: Vec<forgust_runner_protocol::job::RegistryCredentials>,
    http: Option<reqwest::Client>,
    /// reference → its digest, or why it can't be pinned
    pinned: std::collections::HashMap<String, Result<String, String>>,
}

impl<'a> Pinner<'a> {
    fn new(state: &'a AppState, user: Option<&'a User>, docker_auth: Option<&str>) -> Self {
        Pinner { state, user, credentials: registry_credentials(None, docker_auth), http: None, pinned: Default::default() }
    }

    /// Err: why the pipeline can't run (the first reference, in order, that can't be pinned).
    async fn pin(&mut self, jobs: &mut [PlannedJob]) -> anyhow::Result<Result<(), String>> {
        use forgust_runner_protocol::job::MAX_FUNCTIONS;
        use futures::StreamExt as _;
        let mut refs: Vec<(String, PinKind)> = vec![];
        for j in jobs.iter() {
            let mut own: Vec<(&str, PinKind)> = j.steps.iter().filter_map(|s| s.kind.pin().map(|(r, _, kind)| (r, kind))).collect();
            own.sort_unstable();
            own.dedup();
            if own.len() > MAX_FUNCTIONS {
                return Ok(Err(format!(
                    "job `{}` uses {} functions from registries and actions from repositories: at most {MAX_FUNCTIONS}",
                    j.name,
                    own.len()
                )));
            }
            refs.extend(own.into_iter().map(|(r, kind)| (r.to_owned(), kind)));
        }
        refs.sort_unstable();
        refs.dedup();
        if refs.is_empty() {
            return Ok(Ok(()));
        }
        let new: Vec<&(String, PinKind)> = refs.iter().filter(|(r, _)| !self.pinned.contains_key(r)).collect();
        if new.iter().any(|(_, kind)| *kind != PinKind::Action) && self.http.is_none() {
            self.http = Some(
                {
                    let b = crate::tls::http_client()
                        .connect_timeout(std::time::Duration::from_secs(10))
                        .timeout(std::time::Duration::from_secs(20))
                        .user_agent(concat!("forgust/", env!("CARGO_PKG_VERSION")));
                    // whoever pushes names the host: only public ones, as for webhooks
                    if self.state.cfg.ci.action_sources_allow_local { b } else { crate::services::webhooks::public_only(b) }
                }
                .build()?,
            );
        }
        let lookups: Vec<_> = new.into_iter().map(|(r, kind)| self.lookup(r, *kind)).collect();
        let resolved: Vec<(String, anyhow::Result<Result<String, String>>)> =
            futures::stream::iter(lookups).buffer_unordered(4).collect().await;
        for (r, got) in resolved {
            self.pinned.insert(r, got?);
        }
        if let Some(Err(e)) = refs.iter().map(|(r, _)| &self.pinned[r]).find(|p| p.is_err()) {
            return Ok(Err(e.clone()));
        }
        for step in jobs.iter_mut().flat_map(|j| &mut j.steps) {
            if let Some((reference, digest, _)) = step.kind.pin_mut()
                && let Some(Ok(d)) = self.pinned.get(reference)
            {
                digest.clone_from(d);
            }
        }
        Ok(Ok(()))
    }

    /// `r` and its digest (a git action: its commit) now, or why it has none
    /// (an allowed source first).
    async fn lookup(&self, r: &String, kind: PinKind) -> (String, anyhow::Result<Result<String, String>>) {
        let (name, what) = match kind {
            PinKind::Action => {
                let got = crate::ci::actions::pin(self.state, self.user, r).await;
                return (r.clone(), got.map(|p| p.map(|p| p.sha).map_err(|why| format!("`uses: {r}`: {why}"))));
            }
            PinKind::Function => (r.clone(), "functions"),
            PinKind::Image => match ActionRef::parse(r) {
                Ok(ActionRef::Docker { image }) => (image, "Docker actions' images"),
                _ => return (r.clone(), Ok(Err(format!("`uses: {r}` isn't an image")))),
            },
        };
        let source = match crate::ci::actions::source_of(self.state, r) {
            Ok(s) => s,
            Err(e) => return (r.clone(), Ok(Err(format!("`uses: {r}`: {e}")))),
        };
        let sources = &self.state.cfg.ci.action_sources;
        let got = if forgust_runner_protocol::job::action_allowed(sources, &source) {
            self.resolve(r, &name).await
        } else {
            let list = sources.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ");
            Ok(Err(format!("`uses: {r}`: {what} may only come from {list} on this instance")))
        };
        (r.clone(), got)
    }

    /// The digest of `name` (`uses: r`) now, or why it has none.
    async fn resolve(&self, r: &str, name: &str) -> anyhow::Result<Result<String, String>> {
        let image = match forgust_oci::ImageRef::parse(name) {
            Ok(i) => i,
            Err(e) => return Ok(Err(format!("`uses: {r}`: {e}"))),
        };
        if crate::registry::is_ours(self.state, &image) {
            return Ok(crate::registry::pinned_digest(self.state, self.user, &image)
                .await?
                .ok_or_else(|| format!("`uses: {r}`: no such image in this instance's registry, or the pipeline's user can't pull it")));
        }
        if let Some(d) = &image.digest {
            return Ok(Ok(d.clone()));
        }
        let http = self.http.clone().context("no HTTP client")?;
        let c = credentials_for(&self.credentials, name).map(|c| forgust_oci::Credentials { username: c.username, password: c.password });
        let mut client = forgust_oci::Client::for_image(http, &image, false, c);
        if !self.state.cfg.ci.action_sources_allow_local {
            client = client.with_guard(std::sync::Arc::new(crate::services::webhooks::public_literal));
        }
        Ok(client.resolve(image.reference()).await.map_err(|e| {
            // nothing about what answers inside
            if e.chain().any(|c| c.to_string().contains(forgust_oci::REFUSED)) {
                format!("`uses: {r}` can't be pinned: its registry is on an internal address")
            } else {
                format!("`uses: {r}` can't be pinned: {e:#}")
            }
        }))
    }
}

/// `ctx` for `wf`: on a manual run, the run's variables that `wf` declares
/// as inputs are its inputs; every variable stays a pipeline variable too,
/// so one `wf` doesn't declare isn't an error.
fn with_inputs(ctx: &forgust_workflows::Context, wf: &Workflow, t: &Trigger<'_>) -> forgust_workflows::Context {
    let mut ctx = ctx.clone();
    if let (Event::Manual, Some(manual)) = (&ctx.event, &wf.on.manual) {
        ctx.inputs = t.variables.iter().filter(|(k, _)| manual.inputs.contains_key(k)).cloned().collect();
    }
    ctx
}

fn when_str(w: JobWhen) -> &'static str {
    match w {
        JobWhen::OnSuccess => "on_success",
        JobWhen::OnFailure => "on_failure",
        JobWhen::Always => "always",
        JobWhen::Manual => "manual",
        JobWhen::Delayed { .. } => "delayed",
    }
}

/// How many `needs` deep each job is: its column on the pipeline page.
fn depths(jobs: &[PlannedJob]) -> Vec<i32> {
    // planned jobs come after their needs
    let mut out: Vec<i32> = Vec::with_capacity(jobs.len());
    for j in jobs {
        let d = j.needs.iter().filter_map(|n| jobs.iter().position(|o| &o.name == n)).map(|i| out[i] + 1).max().unwrap_or(0);
        out.push(d);
    }
    out
}

/// Stores a workflow's pipeline. None: it follows another, is `grouped` (it or a job of it has a
/// group) and ran for a newer commit already. The group takes its newest pipeline for the newest
/// commit's: a late one would cancel, or undo, what that one deployed.
async fn insert(
    state: &AppState,
    t: &Trigger<'_>,
    s: &Setup,
    workflow: (&str, &str),
    followed: bool,
    grouped: bool,
    planned: Result<Vec<PlannedJob>, String>,
) -> anyhow::Result<Option<i64>> {
    let variables_enc = if t.variables.is_empty() { None } else { Some(state.secrets.encrypt_json(&t.variables)?) };
    let mut tx = state.db.begin().await?;
    if let Some(u) = t.upstream.as_ref().filter(|_| grouped) {
        // one commit at a time: the other's is seen, or comes after
        lock(&mut tx, &format!("ci-follows:{}:{}:{}", t.project_id, t.git_ref, workflow.1)).await?;
        if forgust_db::ci::followed_by_newer(&mut *tx, u.pipeline, workflow.1).await? {
            tracing::info!(upstream = u.pipeline.id, workflow = workflow.1, "not started: it ran for a newer commit");
            return Ok(None);
        }
    }
    let iid = forgust_db::merge_requests::next_iid(&mut *tx, t.project_id, "ci_pipelines").await?;
    let pipeline_id = forgust_db::ci::insert_pipeline(
        &mut *tx,
        NewPipeline {
            project_id: t.project_id,
            iid,
            git_ref: t.git_ref,
            tag: t.tag,
            sha: t.sha,
            before_sha: t.before_sha,
            source: t.source,
            protected: s.protected,
            merge_request_id: t.merge_request_id,
            schedule_id: t.schedule_id,
            user_id: t.user_id,
            yaml_errors: planned.as_ref().err().map(String::as_str),
            variables_enc: variables_enc.as_deref(),
            commit_title: s.commit.as_ref().map(|c| c.subject.as_str()),
            workflow,
            upstream: t.upstream.as_ref().map(|u| (u.pipeline.id, u.conclusion)),
            followed,
            merge_train: t.merge_train,
        },
    )
    .await?;
    if let Ok(jobs) = &planned {
        let depth = depths(jobs);
        for (job, depth) in jobs.iter().zip(depth) {
            let spec = serde_json::json!({ SPEC_KEY: as_definition(job) });
            // a column per depth in `needs` (pages group jobs by `depth`)
            let id = forgust_db::ci::insert_build(
                &mut *tx,
                NewBuild {
                    pipeline_id,
                    project_id: t.project_id,
                    name: &job.name,
                    depth,
                    status: "created",
                    when_: when_str(job.when),
                    allow_failure: job.allow_failure == AllowFailure::Yes,
                    needs: &job.needs,
                    spec: &spec,
                    retry_max: i32::from(job.retry.max),
                    retry_when: &crate::ci::pipeline::retry_rules(&job.retry.when, &job.retry.exit_codes),
                    attempt: 1,
                    tags: &job.runs_on,
                    host: job.image.is_none(),
                    timeout_secs: job.timeout_secs.clamp(60, 30 * 86400) as i32,
                    user_id: t.user_id,
                    resource_group: job.resource_group.as_deref(),
                },
            )
            .await?;
            if let Some(env) = &job.environment {
                crate::ci::environments::on_job_created(&mut tx, &s.project, id, env, t.git_ref, t.tag, t.sha, t.user_id).await?;
            }
        }
    }
    if planned.is_err()
        && let Some(pipeline) = forgust_db::ci::pipeline(&mut *tx, pipeline_id).await?
    {
        // it ended as it was made
        ended(state, &mut tx, &pipeline, "failed").await?;
    }
    tx.commit().await.context("pipeline not stored")?;
    if let Ok(jobs) = &planned {
        let pins = jobs.iter().flat_map(|j| &j.steps).filter_map(|s| s.kind.pin()).map(|(r, digest, _)| (r, digest));
        crate::ci::actions::record_uses(state, t.project_id, false, pins).await;
    }
    Ok(Some(pipeline_id))
}

/// Most pipelines in a row that `on: workflow` starts after the first one:
/// workflows that name each other would go on for ever.
const MAX_FOLLOW_UPS: i64 = 3;

/// How a pipeline ended, as `on: workflow` names it; None while it runs, and
/// for one whose jobs were all skipped.
fn conclusion(status: &str) -> Option<&'static str> {
    match status {
        "success" => Some("success"),
        "failed" => Some("failure"),
        "canceled" => Some("cancelled"),
        _ => None,
    }
}

/// `pipeline` got the status `status` (`tx` records it): when that ends it, a
/// job starts the workflows that wait for it ([`follow_up`]).
pub async fn ended(state: &AppState, tx: &mut sqlx::PgConnection, pipeline: &forgust_db::ci::Pipeline, status: &str) -> anyhow::Result<()> {
    if conclusion(status).is_some() && forgust_db::ci::follow_ups_due(&mut *tx, pipeline.id).await? {
        let job = crate::jobs::WorkflowEnded { pipeline_id: pipeline.id, status: status.to_owned() };
        state.jobs.enqueue(tx, job.request()).await?;
    }
    Ok(())
}

/// Start the `on: workflow` workflows of a pipeline that ended with `status`:
/// for its commit, ref and merge request, as its user. Then what waited for
/// them (auto-merge, a merge train) looks again. When they can't be started, the
/// `last` try ends that wait: a pipeline that passed fails.
pub async fn follow_up(state: &AppState, pipeline_id: i64, status: &str, last: bool) -> anyhow::Result<()> {
    let Some(pl) = forgust_db::ci::pipeline(&state.db, pipeline_id).await? else { return Ok(()) };
    let started = start_followers(state, &pl, status).await;
    if let Err(e) = &started {
        if !last {
            return started;
        }
        tracing::error!(pipeline = pl.id, error = format!("{e:#}"), "the workflows that follow it were not started");
    }
    let fails = started.is_err() && status == "success" && pl.status == "success";
    let mut tx = state.db.begin().await?;
    let now = if fails {
        forgust_db::ci::follow_ups_failed(&mut *tx, pl.id, NOT_FOLLOWED).await?;
        forgust_db::ci::set_pipeline_status(&mut *tx, pl.id, "failed").await?;
        "failed"
    } else {
        // also when one that failed can't be followed: it says so itself, and may pass later
        forgust_db::ci::follow_ups_done(&mut *tx, pl.id).await?;
        status
    };
    crate::services::merge_train::after_pipeline(state, &mut tx, &pl, now).await?;
    tx.commit().await?;
    if started.is_err()
        && let Some(conclusion) = conclusion(status)
    {
        // one that was made and can't be started would hold its `concurrency` group
        for f in forgust_db::ci::follow_ups(&state.db, pl.id, conclusion).await?.iter().filter(|f| f.status == "created") {
            crate::ci::pipeline::cancel(state, f.id).await?;
        }
    }
    if fails {
        crate::ci::pipeline::status_changed(state, &pl, now).await;
    } else {
        crate::ci::on_pipeline_status(state, &pl).await;
    }
    Ok(())
}

/// Why a pipeline whose jobs passed failed: Retry starts those workflows again ([`follow_up_again`]).
const NOT_FOLLOWED: &str = "the workflows that start after this one could not be started: retry the pipeline to start them";

/// Start the workflows that follow a pipeline once more, when it failed only because they could
/// not be: whether it did.
pub async fn follow_up_again(state: &AppState, pipeline_id: i64) -> anyhow::Result<bool> {
    let Some(pl) = forgust_db::ci::pipeline(&state.db, pipeline_id).await? else { return Ok(false) };
    let mut tx = state.db.begin().await?;
    if !forgust_db::ci::follow_ups_again(&mut tx, pl.id).await? {
        return Ok(false);
    }
    ended(state, &mut tx, &pl, "success").await?;
    tx.commit().await?;
    crate::ci::pipeline::status_changed(state, &pl, "success").await;
    Ok(true)
}

async fn start_followers(state: &AppState, pl: &forgust_db::ci::Pipeline, status: &str) -> anyhow::Result<()> {
    let Some(conclusion) = conclusion(status) else { return Ok(()) };
    if !may_follow(state, pl).await? {
        return Ok(());
    }
    let merge_train = forgust_db::ci::is_merge_train(&state.db, pl.id).await?;
    if merge_train {
        // the train first: one being rebuilt is read once it's done, and a car
        // that leaves cancels its pipelines, not those that say why it left
        crate::services::merge_train::pipeline_changed(state, pl.project_id, pl.id, status).await?;
        let starts = match conclusion {
            "success" => forgust_db::merge_trains::of_pipeline(&state.db, pl.id).await?.is_some(),
            "failure" => true,
            // a rebuilt train cancels its old pipelines: that is no news
            _ => false,
        };
        if !starts {
            return Ok(());
        }
    }
    let started = forgust_db::ci::follow_ups(&state.db, pl.id, conclusion).await?;
    let upstream = crate::ci::pipeline::Upstream {
        pipeline: pl,
        conclusion,
        depth: forgust_db::ci::upstream_depth(&state.db, pl.id).await? + 1,
        started: &started,
    };
    let trigger = Trigger {
        tag: pl.tag,
        before_sha: &pl.before_sha,
        merge_request_id: pl.merge_request_id,
        merge_train,
        upstream: Some(upstream),
        ..Trigger::new(pl.project_id, &pl.git_ref, &pl.sha, "workflow", pl.user_id)
    };
    crate::ci::pipeline::create(state, trigger).await?;
    Ok(())
}

/// Whether workflows still start after `pl`, in the name of its user: not in
/// an archived project, nor for someone who may not run them there any more
/// (a merge request's: who may push, as to open one; its protected variables have their own rule).
async fn may_follow(state: &AppState, pl: &forgust_db::ci::Pipeline) -> anyhow::Result<bool> {
    let Some(project) = forgust_db::projects::find(&state.db, pl.project_id).await?.filter(|p| !p.archived()) else { return Ok(false) };
    let Some(user) = pl.user_id else { return Ok(false) };
    let Some(user) = forgust_db::users::find(&state.db, user).await?.filter(|u| u.is_active()) else { return Ok(false) };
    let principal = crate::auth::Principal::User { user, scopes: None };
    let may = crate::auth::authz::asking(async {
        if pl.merge_request_id.is_some() {
            use crate::auth::authz::{ProjectAction, can_project};
            can_project(state, &principal, ProjectAction::Push, &project).await
        } else {
            crate::ci::may_run(state, &principal, &project, &pl.git_ref, pl.tag).await
        }
    });
    may.await.map_err(|e| anyhow::anyhow!("{e:?}"))
}

async fn after_insert(
    state: &AppState,
    settings: &Settings,
    t: &Trigger<'_>,
    pipeline_id: i64,
    concurrency: Option<(String, bool)>,
) -> anyhow::Result<()> {
    let Some(pipeline) = forgust_db::ci::pipeline(&state.db, pipeline_id).await? else { return Ok(()) };
    state.events.publish(AppEvent::Pipeline { project_id: t.project_id, pipeline_id, status: pipeline.status.clone() });
    if pipeline.status == "failed" {
        crate::services::notify::pipeline_finished(state, &pipeline, "failed").await;
        return Ok(());
    }
    let may_start = match concurrency {
        Some((group, cancel)) => join_group(state, &pipeline, &group, Join::New { cancel_in_progress: cancel }).await?,
        None => true,
    };
    // otherwise it waits for the group's running pipeline
    if may_start {
        crate::ci::pipeline::process(state, pipeline_id).await?;
    }
    // a waiting one makes older ones redundant too. Not a merge train's: its
    // merge request's pipelines, and the train's older ones, are the train's
    // to cancel (a cancel the train didn't make takes the car off)
    if settings.auto_cancel_redundant && !t.tag && of_new_commits(t) {
        crate::ci::pipeline::auto_cancel_redundant(state, &pipeline).await?;
    }
    Ok(())
}

/// Whether a commit's message asks for no pipeline for its push or merge
/// request ([`skips_ci`]).
pub fn commit_skips_ci(c: &CommitInfo) -> bool {
    skips_ci(&c.subject) || skips_ci(&c.body)
}

/// Whether a commit message asks for no pipeline: GitHub's and GitLab's
/// words, in any case.
fn skips_ci(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    ["[skip ci]", "[ci skip]", "[no ci]", "[skip actions]", "[actions skip]"].iter().any(|w| m.contains(w))
}

/// A pipeline for new commits: a push's or a merge request's, not a merge
/// train's (the train cancels its own pipelines, and tests what it merges).
fn of_new_commits(t: &Trigger<'_>) -> bool {
    matches!(t.source, "push" | "merge_request_event") && !t.merge_train
}

/// Decide for one group at a time (until `tx` ends): two pushes at once
/// must not both run.
async fn lock_group(tx: &mut sqlx::PgConnection, project_id: i64, group: &str) -> anyhow::Result<()> {
    lock(tx, &format!("ci-concurrency:{project_id}:{group}")).await
}

/// Holds `key` until `tx` ends.
async fn lock(tx: &mut sqlx::PgConnection, key: &str) -> anyhow::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(key).execute(&mut *tx).await?;
    Ok(())
}

/// A pipeline with this status doesn't hold its `concurrency` group: it
/// ended, or only a manual job is left to it (nobody may ever play it).
pub fn out_of_group(status: &str) -> bool {
    crate::ci::pipeline::is_complete(status) || status == "manual"
}

/// Whether another pipeline of the group holds it: it runs (not one that
/// waits for the group, nor one out of it).
fn holds_group(p: &forgust_db::ci::GroupPipeline) -> bool {
    !p.waits && !out_of_group(&p.status)
}

/// How a pipeline joins its workflow's `concurrency` group.
#[derive(Clone, Copy)]
enum Join {
    /// A new pipeline, GitHub's way: with `cancel_in_progress` the others of
    /// the group are canceled and it runs; otherwise it waits while one runs,
    /// and replaces the one that waited (canceled). It waits for those it may
    /// not cancel ([`crate::ci::pipeline::may_replace_pipeline`]).
    New { cancel_in_progress: bool },
    /// One out of the group runs again (a retried, played or delayed job): it
    /// waits while another one runs, and cancels none (a retry is no newer
    /// commit), so pipelines that wait go in turn, oldest first.
    Again,
}

/// Put a pipeline in its workflow's `concurrency` group: whether it may
/// start now (it holds the group), or waits for its turn.
async fn join_group(state: &AppState, pipeline: &forgust_db::ci::Pipeline, group: &str, how: Join) -> anyhow::Result<bool> {
    let (cancel_all, replace) = match how {
        Join::New { cancel_in_progress } => (cancel_in_progress, true),
        Join::Again => (false, false),
    };
    let mut tx = state.db.begin().await?;
    lock_group(&mut tx, pipeline.project_id, group).await?;
    if matches!(how, Join::New { .. })
        && pipeline.source == "workflow"
        && forgust_db::ci::followed_by_newer(&mut *tx, pipeline, &pipeline.workflow_file).await?
    {
        // a newer commit's was made since this one was ([`insert`]): it may hold the group already
        drop(tx);
        crate::ci::pipeline::cancel(state, pipeline.id).await?;
        return Ok(false);
    }
    forgust_db::ci::set_concurrency_group(&mut *tx, pipeline.id, group).await?;
    let others = forgust_db::ci::group_pipelines(&mut *tx, pipeline.project_id, group, pipeline.id).await?;
    let mut to_cancel = Vec::new();
    for o in others.iter().filter(|o| cancel_all || (replace && o.waits)) {
        if crate::ci::pipeline::may_replace_pipeline(state, pipeline.user_id, o.id).await? {
            to_cancel.push(o.id);
        }
    }
    let waits = others.iter().any(|o| holds_group(o) && !to_cancel.contains(&o.id));
    for o in others.iter().filter(|o| o.waits && to_cancel.contains(&o.id)) {
        // canceled like any other (`process` leaves waiting ones alone)
        forgust_db::ci::set_group_wait(&mut *tx, o.id, false).await?;
    }
    // its status says it holds the group (for one joining before its jobs
    // start) or waits; this also clears the wait a pipeline canceled while it
    // waited kept before 0.14
    forgust_db::ci::set_group_wait(&mut *tx, pipeline.id, waits).await?;
    tx.commit().await?;
    for id in to_cancel {
        crate::ci::pipeline::cancel(state, id).await?;
    }
    if waits {
        state.events.publish(AppEvent::Pipeline {
            project_id: pipeline.project_id,
            pipeline_id: pipeline.id,
            status: "waiting_for_resource".into(),
        });
    }
    Ok(!waits)
}

/// A pipeline runs again (a retried, played or delayed job): one out of its
/// `concurrency` group joins it again ([`Join::Again`]). Whether it may go on
/// now: not while it waits for its turn.
pub async fn rejoin_group(state: &AppState, pipeline_id: i64) -> anyhow::Result<bool> {
    let Some(group) = forgust_db::ci::concurrency_group(&state.db, pipeline_id).await? else { return Ok(true) };
    let Some(pipeline) = forgust_db::ci::pipeline(&state.db, pipeline_id).await? else { return Ok(true) };
    if !out_of_group(&pipeline.status) {
        // it holds the group, or waits for its turn already
        return Ok(!(pipeline.status == "waiting_for_resource" && forgust_db::ci::group_waits(&state.db, pipeline_id).await?));
    }
    join_group(state, &pipeline, &group, Join::Again).await
}

/// A pipeline of a `concurrency` group ended, or only a manual job is left to
/// it: the one that waited starts.
pub async fn group_moves_on(state: &AppState, pipeline: &forgust_db::ci::Pipeline) -> anyhow::Result<()> {
    let Some(group) = forgust_db::ci::concurrency_group(&state.db, pipeline.id).await? else { return Ok(()) };
    let mut tx = state.db.begin().await?;
    lock_group(&mut tx, pipeline.project_id, &group).await?;
    let others = forgust_db::ci::group_pipelines(&mut *tx, pipeline.project_id, &group, pipeline.id).await?;
    // another one runs (one that canceled this one): it'll hand over itself
    let next = if others.iter().any(holds_group) { None } else { others.iter().find(|o| o.waits).map(|o| o.id) };
    if let Some(id) = next {
        forgust_db::ci::set_group_wait(&mut *tx, id, false).await?;
    }
    tx.commit().await?;
    if let Some(id) = next {
        crate::ci::pipeline::process(state, id).await?;
    }
    Ok(())
}

/// A delayed workflow job's wait, in seconds.
pub fn start_in_secs(b: &Build) -> Option<u64> {
    match planned_job(b)?.when {
        JobWhen::Delayed { secs } => Some(secs),
        _ => None,
    }
}

/// What a Forgust runner receives for a claimed workflow job: the planned
/// job, its token, and its environment, lowest precedence first (GitLab's
/// order): predefined variables, the workflow's `env:`, the instance's,
/// groups' and project's CI/CD variables, then the pipeline's own.
/// Why a job can't be prepared that its workflow can fix: the job fails
/// with it in its log, not only in the server's.
#[derive(Debug)]
pub struct JobProblem(pub String);

impl std::fmt::Display for JobProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for JobProblem {}

pub async fn runner_job(
    state: &AppState,
    runner: &forgust_db::ci::Runner,
    build: &Build,
    token: &str,
    via: Option<&str>,
) -> anyhow::Result<forgust_runner_protocol::job::Job> {
    use forgust_runner_protocol::job::{EnvVar, JobId, ProjectRef};
    let db = &state.db;
    let planned = planned_job(build).context("not a workflow job")?;
    let pipeline = forgust_db::ci::pipeline(db, build.pipeline_id).await?.context("pipeline missing")?;
    let project = forgust_db::projects::find(db, build.project_id).await?.context("project missing")?;
    let user = match build.user_id {
        Some(u) => forgust_db::users::find(db, u).await?,
        None => None,
    };
    let mr = match pipeline.merge_request_id {
        Some(id) => forgust_db::merge_requests::find_by_id(db, id).await?,
        None => None,
    };
    let commit = state.storage.commit(project.id, &pipeline.sha).await.ok().flatten();
    let pipeline_vars: Vec<(String, String)> = match forgust_db::ci::pipeline_variables(db, pipeline.id).await? {
        Some(enc) => state.secrets.decrypt_json(&enc)?,
        None => Vec::new(),
    };
    let builtin = crate::ci::pipeline::is_system(&pipeline.source);
    // built-in Renovate and scanners (ADR-0023, ADR-0024): none of the
    // project's, groups' or instance's variables
    let settings_vars =
        if builtin { Default::default() } else { crate::ci::settings_variables(state, &project, pipeline.protected).await? };

    let mut predefined = crate::ci::variables::pipeline_vars(
        state,
        &crate::ci::variables::PipelineInfo {
            project: &project,
            pipeline: &pipeline,
            user: user.as_ref(),
            commit: commit.as_ref(),
            mr: mr.as_ref(),
        },
    );
    predefined.extend(crate::ci::variables::job_vars(state, &project, build, runner, token, planned.node));
    predefined.extend(crate::ci::builtin_job_variables(state, &project, &pipeline, user.as_ref(), i64::from(build.timeout_secs)).await?);
    // where it deploys, its OIDC tokens, and what it reads from the secret storage: its own
    // `secrets:` win over the settings' variables, and a variable of the run's over those
    let own_secrets = if builtin { Vec::new() } else { crate::ci::secrets::of_job(&planned) };
    let mut wanted = settings_vars.references;
    wanted.retain(|w| !own_secrets.iter().any(|o| o.name == w.name) && !pipeline_vars.iter().any(|(name, _)| *name == w.name));
    wanted.extend(own_secrets);
    let deploys = crate::ci::environments::Deploys {
        project: &project,
        pipeline: &pipeline,
        build,
        user: user.as_ref(),
        runner_id: runner.id,
        environment: planned.environment.as_ref(),
        id_tokens: &planned.id_tokens,
        secrets: wanted,
    };
    let given = deploys.variables(state).await?;
    predefined.extend(given.variables);

    let var = |v: crate::ci::variables::Var| EnvVar { name: v.key, value: v.value, masked: v.masked, file: v.file };
    let mut env: Vec<EnvVar> = predefined.into_iter().map(var).collect();
    let github = GitHubVars {
        project: &project,
        pipeline: &pipeline,
        build,
        user: user.as_ref(),
        mr: mr.as_ref(),
        inputs: if pipeline.source == "web" { &pipeline_vars } else { &[] },
    };
    for v in github.vars(state) {
        if !env.iter().any(|e| e.name == v.name) {
            env.push(v);
        }
    }
    // a plain `external_url`: a runner on this server's own TLS gives it to its jobs too
    let external = state.cfg.server.external_url.trim_end_matches('/');
    let via = via.filter(|_| external.starts_with("http://"));
    if let Some(via) = via {
        over_tls(&mut env, external, via, state.runner_ca.pem());
    }
    env.extend(planned.env.iter().cloned());
    // the jobs it needs (their latest tries): what they give it
    let builds = if planned.needs.is_empty() { vec![] } else { forgust_db::ci::builds_of_pipeline(db, build.pipeline_id).await? };
    // the dotenv reports of the jobs whose artifacts it downloads, earlier jobs
    // first, over its own variables
    let downloads: Vec<&Build> = planned.artifacts_from.iter().filter_map(|n| latest(&builds, n)).collect();
    env.extend(crate::ci::variables::dotenv_of(db, &downloads).await?.into_iter().map(var));
    // file variables are written out by the step agent
    env.extend(settings_vars.values.into_iter().map(var));
    // an input's name may hold a `-`, a variable's can't: `${{ inputs.… }}` reads it
    env.extend(pipeline_vars.into_iter().filter(|(name, _)| !name.contains('-')).map(|(name, value)| EnvVar {
        name,
        value,
        masked: false,
        file: false,
    }));
    env.extend(given.secrets.into_iter().map(var));

    let cache_files = planned.cache_files.clone();
    let needs = if planned.needs.is_empty() { Default::default() } else { needs_of(state, build, &builds, &planned.needs).await? };
    let mut job =
        planned.into_job(JobId(build.id), pipeline.id, ProjectRef { id: project.id, path: project.full_path.clone() }, token.to_owned());
    // the pipeline's commit, and where the project and the forge are now: its definition leaves them out
    let git_ref = if pipeline.tag { GitRef::Tag(pipeline.git_ref.clone()) } else { GitRef::Branch(pipeline.git_ref.clone()) };
    let forge = via.unwrap_or(external);
    let base = format!("{forge}/");
    for c in checkouts(&mut job.steps) {
        c.sha.clone_from(&pipeline.sha);
        c.git_ref = git_ref.full();
        c.url = format!("{forge}/{}.git", project.full_path);
        c.base = Some(base.clone());
    }
    // the runner's own limit may have shortened it at claim time
    job.timeout_secs = u64::try_from(build.timeout_secs).unwrap_or(job.timeout_secs);
    job.env = env;
    // private images and functions: Forgust's registry with the job token, others from DOCKER_AUTH_CONFIG
    let docker_auth = job.env.iter().rev().find(|e| e.name == "DOCKER_AUTH_CONFIG").map(|e| e.value.clone());
    let own_host = state.cfg.registry.enabled.then(|| crate::registry::host(state));
    job.own_registry = own_host.clone().filter(|_| via.is_some());
    let own = own_host.as_deref().map(|h| (h, token));
    job.registry_credentials = registry_credentials(own, docker_auth.as_deref());
    if let Some(image) = &mut job.image {
        image.credentials = credentials_for(&job.registry_credentials, &image.name);
        // Renovate's own: for the runner's pull alone, out of what the job can read
        if image.credentials.is_none() && pipeline.source == crate::services::renovate::SOURCE {
            let registry = registry_of(&image.name);
            image.credentials = crate::services::renovate::pull_credentials(state, registry).await?.map(|c| {
                forgust_runner_protocol::job::RegistryCredentials {
                    // Docker Hub as Docker names it
                    registry: if registry == "docker.io" { "https://index.docker.io/v1/" } else { registry }.to_owned(),
                    username: c.username,
                    password: c.password,
                }
            });
        }
    }
    for s in &mut job.services {
        s.image.credentials = credentials_for(&job.registry_credentials, &s.image.name);
    }
    job.action_sources = state.cfg.ci.action_sources.clone();
    job.needs = needs;
    resolve_transfers(state, &mut job, build, &builds, &pipeline, &cache_files).await?;
    Ok(job)
}

/// Point the variables a job reaches Forgust with at `via` instead of
/// `external`, and give it the authority of its certificate.
fn over_tls(env: &mut Vec<forgust_runner_protocol::job::EnvVar>, external: &str, via: &str, ca: &str) {
    use forgust_runner_protocol::job::EnvVar;
    let url = url::Url::parse(via).ok();
    let host = url.as_ref().and_then(|u| u.host_str()).unwrap_or_default().to_owned();
    let port = url.as_ref().and_then(|u| u.port_or_known_default()).unwrap_or(443).to_string();
    let (from, to) = (external.trim_start_matches("http://"), via.trim_start_matches("https://"));
    for e in env.iter_mut() {
        match e.name.as_str() {
            "CI_SERVER_URL" | "CI_API_V4_URL" | "GITHUB_SERVER_URL" | "GITHUB_API_URL" | "GITHUB_GRAPHQL_URL" => {
                if let Some(rest) = e.value.strip_prefix(external) {
                    e.value = format!("{via}{rest}");
                }
            }
            // http://gitlab-ci-token:<token>@host/path.git
            "CI_REPOSITORY_URL" => {
                if let Some((user, rest)) = e.value.strip_prefix("http://").and_then(|v| v.split_once('@'))
                    && let Some(path) = rest.strip_prefix(from)
                {
                    e.value = format!("https://{user}@{to}{path}");
                }
            }
            "CI_SERVER_PROTOCOL" => e.value = "https".into(),
            "CI_SERVER_HOST" | "CI_SERVER_FQDN" => e.value.clone_from(&host),
            "CI_SERVER_PORT" => e.value.clone_from(&port),
            _ => {}
        }
    }
    // GitLab's name for it; Node adds its own to the authorities it knows
    env.extend(["CI_SERVER_TLS_CA_FILE", "NODE_EXTRA_CA_CERTS"].map(|name| EnvVar {
        name: name.into(),
        value: ca.to_owned(),
        masked: false,
        file: true,
    }));
}

/// The latest try of the job named `name` (a retry replaces it).
fn latest<'a>(builds: &'a [Build], name: &str) -> Option<&'a Build> {
    builds.iter().filter(|b| b.name == name).max_by_key(|b| b.id)
}

/// Most outputs a job keeps, and their sizes (GitHub's 1 MiB in all).
const MAX_OUTPUTS: usize = 64;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_OUTPUTS_BYTES: usize = 1024 * 1024;

/// The outputs a runner reported, within bounds: the first ones by name,
/// each value whole or left out.
pub fn bounded_outputs(outputs: std::collections::BTreeMap<String, String>) -> serde_json::Value {
    let mut kept = serde_json::Map::new();
    let mut total = 0;
    for (k, v) in outputs.into_iter().take(MAX_OUTPUTS) {
        if k.len() > 256 || v.len() > MAX_OUTPUT_BYTES || total + v.len() > MAX_OUTPUTS_BYTES {
            continue;
        }
        total += v.len();
        kept.insert(k, v.into());
    }
    serde_json::Value::Object(kept)
}

/// What `needs.<job>` reads for the jobs `build` needs (by name), by their
/// key: the latest try of each; a matrix's jobs as one, failed when one
/// failed, their outputs merged (GitHub's rules).
async fn needs_of(
    state: &AppState,
    build: &Build,
    builds: &[Build],
    needs: &[String],
) -> anyhow::Result<std::collections::BTreeMap<String, forgust_runner_protocol::job::Need>> {
    use forgust_runner_protocol::job::Need;
    let outputs = forgust_db::ci::pipeline_outputs(&state.db, build.pipeline_id).await?;
    let outputs: std::collections::HashMap<i64, serde_json::Value> = outputs.into_iter().collect();
    let rank = |r: &str| ["success", "skipped", "cancelled", "failure"].iter().position(|x| *x == r).unwrap_or(0);
    let mut out: std::collections::BTreeMap<String, Need> = Default::default();
    for b in builds.iter().filter(|b| !b.retried && needs.contains(&b.name)) {
        let Some(key) = planned_job(b).map(|p| p.key) else { continue };
        let result = if b.status == "canceling" { "cancelled" } else { conclusion(&b.status).unwrap_or("skipped") };
        let need = out.entry(key).or_insert_with(|| Need { result: result.into(), outputs: Default::default() });
        if rank(result) > rank(&need.result) {
            need.result = result.into();
        }
        if let Some(o) = outputs.get(&b.id).and_then(|o| o.as_object()) {
            need.outputs.extend(o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))));
        }
    }
    Ok(out)
}

/// The variables GitHub's actions read (`GITHUB_*`), with Forgust's values:
/// the `github` context the pipeline was planned with, and what only its
/// build has.
struct GitHubVars<'a> {
    project: &'a Project,
    pipeline: &'a forgust_db::ci::Pipeline,
    build: &'a Build,
    user: Option<&'a User>,
    mr: Option<&'a MergeRequest>,
    /// A manual run's variables: its inputs.
    inputs: &'a [(String, String)],
}

impl GitHubVars<'_> {
    fn vars(&self, state: &AppState) -> Vec<forgust_runner_protocol::job::EnvVar> {
        let (p, pl) = (self.project, self.pipeline);
        let git_ref = if pl.tag { GitRef::Tag(pl.git_ref.clone()) } else { GitRef::Branch(pl.git_ref.clone()) };
        let server = state.cfg.server.external_url.trim_end_matches('/');
        let actor = self.user.map(|u| u.username.as_str()).unwrap_or_default();
        let github = forgust_workflows::GitHub {
            event_name: event_name(&pl.source, pl.tag).unwrap_or_default(),
            git_ref: &git_ref,
            sha: &pl.sha,
            repository: &p.full_path,
            server_url: server,
            actor,
            base_ref: self.mr.map(|m| m.target_branch.as_str()),
            head_ref: self.mr.map(|m| m.source_branch.as_str()),
        };
        let mut ev = serde_json::json!({
            "ref": git_ref.full(),
            "after": pl.sha,
            "repository": crate::github_api::repository_json(&state.cfg, p),
            "sender": { "login": actor },
        });
        if !pl.before_sha.is_empty() && pl.before_sha.bytes().any(|b| b != b'0') {
            ev["before"] = pl.before_sha.clone().into();
        }
        if let Some(mr) = self.mr {
            ev["pull_request"] = serde_json::json!({
                "number": mr.iid,
                "head": { "ref": mr.source_branch, "sha": pl.sha },
                "base": { "ref": mr.target_branch },
            });
            ev["number"] = mr.iid.into();
        }
        if !self.inputs.is_empty() {
            ev["inputs"] = self.inputs.iter().map(|(k, v)| (k.clone(), serde_json::Value::from(v.as_str()))).collect();
        }
        let plain =
            |name: &str, value: String| forgust_runner_protocol::job::EnvVar { name: name.into(), value, masked: false, file: false };
        let mut out = vec![plain("GITHUB_ACTIONS", "true".into()), plain("CI", "true".into())];
        out.extend(github.fields().into_iter().map(|(k, v)| plain(&format!("GITHUB_{}", k.to_ascii_uppercase()), v)));
        out.extend([
            plain("GITHUB_API_URL", format!("{server}{}", crate::github_api::PATH)),
            // no such API here (`github_api` says so), but without it GitHub's
            // toolkit takes github.com's, and an action sends it the token it was given
            plain("GITHUB_GRAPHQL_URL", format!("{server}{}/graphql", crate::github_api::PATH)),
            plain("GITHUB_RUN_ID", pl.id.to_string()),
            plain("GITHUB_RUN_NUMBER", pl.iid.to_string()),
            plain("GITHUB_RUN_ATTEMPT", self.build.attempt.to_string()),
            plain("GITHUB_JOB", self.build.name.clone()),
            plain("GITHUB_WORKFLOW", pl.workflow.clone()),
            plain("GITHUB_WORKFLOW_REF", format!("{}/{}@{}", p.full_path, pl.workflow_file, git_ref.full())),
        ]);
        out.push(forgust_runner_protocol::job::EnvVar {
            name: "GITHUB_EVENT_PATH".into(),
            value: ev.to_string(),
            masked: false,
            file: true,
        });
        out
    }
}

/// What only the server knows in transfer steps: the ids of the jobs whose
/// artifacts come down, and the cache keys (files hashed at the commit, then
/// scoped to whether the ref is protected, or to the built-in pipeline).
async fn resolve_transfers(
    state: &AppState,
    job: &mut forgust_runner_protocol::job::Job,
    build: &Build,
    builds: &[Build],
    pipeline: &forgust_db::ci::Pipeline,
    cache_files: &[(String, Vec<String>)],
) -> anyhow::Result<()> {
    use forgust_runner_protocol::job::StepKind;
    // a cache's restore and save hash the same files: once; the commit's
    // files are listed once, for every cache's patterns
    let mut hashes: std::collections::HashMap<&[String], String> = std::collections::HashMap::new();
    let mut listed: Option<Vec<forgust_storage::TreeBlob>> = None;
    for step in &mut job.steps {
        match &mut step.kind {
            StepKind::DownloadArtifacts { from } => {
                for f in from.iter_mut() {
                    f.id = latest(builds, &f.name).map_or(0, |b| b.id);
                }
                from.retain(|f| f.id != 0);
            }
            StepKind::RestoreCache(c) | StepKind::SaveCache(c) => {
                if let Some((_, files)) = cache_files.iter().find(|(id, _)| *id == step.id) {
                    let hash = match hashes.get(files.as_slice()) {
                        Some(h) => h.clone(),
                        None => {
                            let h = files_hash(state, build.project_id, &pipeline.sha, files, &mut listed).await?;
                            hashes.insert(files, h.clone());
                            h
                        }
                    };
                    c.key = if c.key.is_empty() { hash } else { format!("{}-{hash}", c.key) };
                }
                c.key = cache_key(&c.key, pipeline);
            }
            _ => {}
        }
    }
    Ok(())
}

/// A cache key as `pipeline`'s jobs use it: protected refs never share a
/// cache with the rest (any Developer can fill an unprotected one, and
/// protected jobs run with protected variables), and Forgust's own pipelines
/// have caches no project job can name (a job could otherwise plant files, a
/// Renovate `config.js`, that run with the instance's credentials).
pub fn cache_key(key: &str, pipeline: &forgust_db::ci::Pipeline) -> String {
    use forgust_runner_protocol::transfer::{builtin_cache_key, scoped_cache_key};
    if crate::ci::pipeline::is_system(&pipeline.source) {
        builtin_cache_key(key, &pipeline.source)
    } else {
        scoped_cache_key(key, pipeline.protected)
    }
}

/// Most files of a commit `hashFiles` patterns look through.
const HASH_FILES_MAX_LISTED: usize = 50_000;
/// Most files they may match.
const HASH_FILES_MAX_MATCHED: usize = 1_000;

/// A short hash of these files' contents at the commit (a missing file
/// counts as missing), for cache keys that change with them. With patterns
/// ([`forgust_workflows::hash_files`]), the files they match, by path,
/// from the commit's files (`listed`: listed once per job).
async fn files_hash(
    state: &AppState,
    project_id: i64,
    sha: &str,
    files: &[String],
    listed: &mut Option<Vec<forgust_storage::TreeBlob>>,
) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    if files.iter().any(|f| forgust_workflows::hash_files::is_pattern(f)) {
        // checked when the pipeline was planned
        let patterns = forgust_workflows::hash_files::HashFiles::new(files).map_err(anyhow::Error::msg)?;
        let blobs = match listed {
            Some(b) => b,
            None => {
                let (blobs, truncated) = state.storage.tree_blobs(project_id, sha, HASH_FILES_MAX_LISTED).await?;
                if truncated {
                    return Err(JobProblem(format!(
                        "the commit has more than {HASH_FILES_MAX_LISTED} files: name the files a cache key hashes instead of patterns"
                    ))
                    .into());
                }
                listed.insert(blobs)
            }
        };
        let mut matched: Vec<(&str, &str)> =
            blobs.iter().filter(|b| patterns.is_match(&b.path)).map(|b| (b.path.as_str(), b.oid.as_str())).collect();
        if matched.len() > HASH_FILES_MAX_MATCHED {
            return Err(
                JobProblem(format!("the patterns of a cache key match more than {HASH_FILES_MAX_MATCHED} files: narrow them")).into()
            );
        }
        matched.sort_unstable();
        for (path, oid) in matched {
            h.update(path.as_bytes());
            h.update([0]);
            h.update(oid.as_bytes());
            h.update([0]);
        }
        return Ok(hex::encode(&h.finalize()[..8]));
    }
    for f in files {
        let f = f.trim_start_matches("./").trim_end_matches('/');
        let (dir, name) = f.rsplit_once('/').unwrap_or(("", f));
        let id = match state.storage.tree(project_id, sha, dir).await {
            Ok(entries) => entries.into_iter().find(|e| e.name == name).map(|e| e.id),
            Err(forgust_storage::StorageError::PathNotFound(_) | forgust_storage::StorageError::Invalid(_)) => None,
            Err(e) => return Err(e.into()),
        };
        h.update(f.as_bytes());
        h.update([0]);
        h.update(id.as_deref().unwrap_or("missing").as_bytes());
        h.update([0]);
    }
    Ok(hex::encode(&h.finalize()[..8]))
}

use forgust_oci::{registry_key, registry_of};

#[derive(serde::Deserialize)]
struct DockerAuthConfig {
    #[serde(default)]
    auths: std::collections::HashMap<String, DockerAuth>,
}

#[derive(serde::Deserialize)]
struct DockerAuth {
    auth: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

/// The credentials a job pulls with: for Forgust's own registry (`own`: its
/// host and the job token) the job's, then each entry of
/// `DOCKER_AUTH_CONFIG`, a CI variable holding Docker's `config.json` (as in
/// GitLab). An entry that can't be read is left out.
fn registry_credentials(own: Option<(&str, &str)>, docker_auth: Option<&str>) -> Vec<forgust_runner_protocol::job::RegistryCredentials> {
    use base64::Engine as _;
    use forgust_runner_protocol::job::RegistryCredentials;
    let mut out = Vec::new();
    if let Some((host, token)) = own {
        out.push(RegistryCredentials { registry: host.into(), username: "gitlab-ci-token".into(), password: token.into() });
    }
    let config: Option<DockerAuthConfig> = docker_auth.and_then(|c| serde_json::from_str(c).ok());
    let mut auths: Vec<(String, DockerAuth)> = config.map(|c| c.auths.into_iter().collect()).unwrap_or_default();
    auths.sort_by(|a, b| a.0.cmp(&b.0));
    for (key, entry) in auths {
        let pair = match (&entry.auth, entry.username, entry.password) {
            (Some(auth), _, _) => base64::engine::general_purpose::STANDARD
                .decode(auth.trim())
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .and_then(|plain| plain.split_once(':').map(|(u, p)| (u.to_owned(), p.to_owned()))),
            (None, Some(u), Some(p)) => Some((u, p)),
            _ => None,
        };
        // ours stays the job token's
        if let Some((username, password)) = pair
            && !out.iter().any(|c| registry_key(&c.registry).eq_ignore_ascii_case(registry_key(&key)))
        {
            out.push(RegistryCredentials { registry: key, username, password });
        }
    }
    out
}

/// Of `list`, the credentials for `image`'s registry. None: pulled anonymously.
fn credentials_for(
    list: &[forgust_runner_protocol::job::RegistryCredentials],
    image: &str,
) -> Option<forgust_runner_protocol::job::RegistryCredentials> {
    let registry = registry_of(image);
    list.iter().find(|c| registry_key(&c.registry).eq_ignore_ascii_case(registry)).cloned()
}

/// Whether a failure with `exit_code` is one the job allows
/// (`allow-failure: { exit-codes: [...] }`).
pub fn allowed_exit_code(b: &Build, exit_code: i32) -> bool {
    planned_job(b).is_some_and(|j| matches!(&j.allow_failure, AllowFailure::ExitCodes(codes) if codes.contains(&exit_code)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_ci_words() {
        assert!(skips_ci("docs: typo [skip ci]"));
        assert!(skips_ci("[CI SKIP] bump"));
        assert!(skips_ci("chore: x [skip actions]"));
        assert!(!skips_ci("fix: skip ci when nothing changed"));
    }

    #[test]
    fn images_find_their_registry() {
        assert_eq!(registry_of("alpine:3.20"), "docker.io");
        assert_eq!(registry_of("library/alpine"), "docker.io");
        assert_eq!(registry_of("ghcr.io/o/i:1@sha256:ab"), "ghcr.io");
        assert_eq!(registry_of("forge.local:8443/g/p/img"), "forge.local:8443");
        assert_eq!(registry_of("localhost/img"), "localhost");
        assert_eq!(registry_key("https://index.docker.io/v1/"), "docker.io");
        assert_eq!(registry_key("registry.example.com"), "registry.example.com");
    }

    fn pull_credentials(
        image: &str,
        own: Option<(&str, &str)>,
        docker_auth: Option<&str>,
    ) -> Option<forgust_runner_protocol::job::RegistryCredentials> {
        credentials_for(&registry_credentials(own, docker_auth), image)
    }

    #[test]
    fn pull_credentials_come_from_the_job_token_or_docker_auth_config() {
        let own = Some(("forge.example.com", "fgcbt-job"));
        let c = pull_credentials("forge.example.com/acme/app/build:1", own, None).unwrap();
        assert_eq!((c.registry.as_str(), c.username.as_str(), c.password.as_str()), ("forge.example.com", "gitlab-ci-token", "fgcbt-job"));
        // "bob:s3cret" in base64, and a username/password pair
        let config = r#"{"auths": {"https://index.docker.io/v1/": {"auth": "Ym9iOnMzY3JldA=="},
                                   "ghcr.io": {"username": "ann", "password": "tok"}}}"#;
        let hub = pull_credentials("private/img", own, Some(config)).unwrap();
        assert_eq!((hub.registry.as_str(), hub.username.as_str(), hub.password.as_str()), ("https://index.docker.io/v1/", "bob", "s3cret"));
        let gh = pull_credentials("ghcr.io/ann/img", own, Some(config)).unwrap();
        assert_eq!((gh.username.as_str(), gh.password.as_str()), ("ann", "tok"));
        // nothing for an unknown registry, broken config, or no registry of ours
        assert!(pull_credentials("quay.io/x/y", own, Some(config)).is_none());
        assert!(pull_credentials("ghcr.io/ann/img", own, Some("not json")).is_none());
        assert!(pull_credentials("forge.example.com/acme/app", None, None).is_none());
        // the job token wins for our own registry, whatever DOCKER_AUTH_CONFIG says
        let mine = r#"{"auths": {"forge.example.com": {"username": "x", "password": "y"}}}"#;
        assert_eq!(pull_credentials("forge.example.com/a/b", own, Some(mine)).unwrap().password, "fgcbt-job");
        assert_eq!(registry_credentials(own, Some(config)).len(), 3);
    }
}
