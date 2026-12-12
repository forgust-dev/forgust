//! Pipelines from `.forgust/workflows`, for Forgust runners.
//!
//! One source of CI per commit: when the commit has a workflow file, its
//! workflows are the only CI (`.gitlab-ci.yml` is ignored); each workflow the
//! event triggers becomes a pipeline of its own. A file that doesn't read, or
//! a workflow that doesn't plan, still makes a failed pipeline that says why.

use anyhow::Context as _;
use forgust_db::ci::ProjectCiSettings as Settings;
use forgust_db::ci::{Build, NewBuild, NewPipeline};
use forgust_db::merge_requests::MergeRequest;
use forgust_db::projects::Project;
use forgust_db::users::User;
use forgust_storage::CommitInfo;
use forgust_workflows::model::{AllowFailure, JobWhen, MergeRequestAction};
use forgust_workflows::{Event, GitRef, PlannedJob, Workflow};
use serde::Deserialize as _;

use crate::ci::pipeline::{Created, Trigger};
use crate::events::Event as AppEvent;
use crate::state::AppState;

/// Where a workflow job sits in `ci_builds.spec`: a key of its own, so it is
/// never read as a `.gitlab-ci.yml` job.
const SPEC_KEY: &str = "forgust_workflow";
/// Largest workflow file read.
const MAX_FILE: usize = 512 * 1024;
/// Most workflow files read from one commit.
const MAX_FILES: usize = 50;

/// The planned job of a workflow build; None for a `.gitlab-ci.yml` one.
pub fn planned_job(b: &Build) -> Option<PlannedJob> {
    b.spec.get(SPEC_KEY).and_then(|v| PlannedJob::deserialize(v).ok())
}

/// A workflow file at the commit: its path and its text (or why it can't be read).
pub struct File {
    pub path: String,
    pub source: Result<String, String>,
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
        let source = match state.storage.blob(project_id, sha, &path, MAX_FILE).await {
            Ok(b) if b.truncated => Err(format!("{path}: larger than {} KiB", MAX_FILE / 1024)),
            Ok(b) => String::from_utf8(b.data).map_err(|_| format!("{path}: not UTF-8")),
            // that file's pipeline fails and says why; the others still run
            Err(e) => Err(format!("{path}: can't be read: {e}")),
        };
        out.push(File { path, source });
    }
    Ok(out)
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
async fn event(state: &AppState, t: &Trigger<'_>, mr: Option<&MergeRequest>) -> anyhow::Result<Result<Event, String>> {
    Ok(Ok(match t.source {
        "push" => Event::Push { git_ref: git_ref(t), changed: None },
        "merge_request_event" => {
            let Some(mr) = mr else { return Ok(Err("the merge request is gone".into())) };
            let action = if forgust_db::ci::mr_has_pipeline(&state.db, mr.id).await? {
                MergeRequestAction::Updated
            } else {
                MergeRequestAction::Opened
            };
            Event::MergeRequest { target_branch: mr.target_branch.clone(), action, changed: None }
        }
        "web" => Event::Manual,
        "api" | "trigger" => Event::Api,
        "schedule" => {
            return Ok(Err(format!("pipeline schedules don't run the workflows of {} yet", forgust_workflows::DIR)));
        }
        other => return Ok(Err(format!("`{other}` pipelines don't run workflows"))),
    }))
}

fn uses_paths(wf: &Workflow, event: &Event) -> bool {
    match event {
        Event::Push { git_ref: GitRef::Branch(_), .. } => {
            wf.on.push.as_ref().is_some_and(|f| f.paths.is_some() || f.paths_ignore.is_some())
        }
        Event::MergeRequest { .. } => wf.on.merge_request.as_ref().is_some_and(|f| f.paths.is_some() || f.paths_ignore.is_some()),
        _ => false,
    }
}

/// The pipelines of the triggered workflows.
pub async fn create(state: &AppState, t: &Trigger<'_>, files: Vec<File>, s: Setup) -> anyhow::Result<Created> {
    let mut event = match event(state, t, s.mr.as_ref()).await? {
        Ok(e) => e,
        Err(why) => return Ok(Created::Skipped(why)),
    };

    // read every file; the broken ones become failed pipelines
    let mut read: Vec<(String, Result<Workflow, String>)> = Vec::with_capacity(files.len());
    for f in files {
        let wf = f.source.and_then(|src| forgust_workflows::parse(&src, &f.path).map_err(|e| e.to_string()));
        read.push((f.path, wf));
    }
    if read.iter().any(|(_, wf)| wf.as_ref().is_ok_and(|w| uses_paths(w, &event))) {
        let changed = crate::ci::pipeline::changed_paths(state, t, s.mr.as_ref()).await?;
        match &mut event {
            Event::Push { changed: c, .. } | Event::MergeRequest { changed: c, .. } => *c = changed,
            _ => {}
        }
    }

    let settings_vars = crate::ci::settings_variables(state, &s.project, s.protected).await?;
    // to pin functions from private registries (the run's own variables win)
    let docker_auth = t
        .variables
        .iter()
        .rev()
        .find(|(k, _)| k == "DOCKER_AUTH_CONFIG")
        .map(|(_, v)| v.clone())
        .or_else(|| settings_vars.iter().rev().find(|v| v.key == "DOCKER_AUTH_CONFIG").map(|v| v.value.clone()));
    let mut pinner = Pinner::new(state, s.user.as_ref(), docker_auth.as_deref());
    let vars = settings_vars.into_iter().filter(|v| !v.masked && !v.file).map(|v| (v.key, v.value)).collect();
    let ctx = forgust_workflows::Context {
        event: event.clone(),
        git_ref: git_ref(t),
        sha: t.sha.to_owned(),
        repository: s.project.full_path.clone(),
        server_url: state.cfg.server.external_url.trim_end_matches('/').to_owned(),
        clone_url: state.cfg.http_clone_url(&s.project.full_path),
        actor: s.user.as_ref().map(|u| u.username.clone()).unwrap_or_default(),
        vars,
        inputs: Default::default(),
        base_ref: s.mr.as_ref().map(|m| m.target_branch.clone()),
        head_ref: s.mr.as_ref().map(|m| m.source_branch.clone()),
    };

    let mut ids = Vec::new();
    for (path, wf) in read {
        let stem = path.rsplit('/').next().unwrap_or(&path);
        let stem = stem.strip_suffix(".yml").or_else(|| stem.strip_suffix(".yaml")).unwrap_or(stem).to_owned();
        let (name, planned) = match wf {
            Err(e) => (stem, Err(e)),
            Ok(wf) => {
                if !wf.triggered_by(&event) {
                    continue;
                }
                let planned = forgust_workflows::plan(&wf, &with_inputs(&ctx, &wf, t)).map_err(|e| e.to_string());
                if matches!(&planned, Ok(jobs) if jobs.is_empty()) {
                    // every job's `if:` was false: nothing to run
                    continue;
                }
                let planned = match planned {
                    Ok(mut jobs) => match pinner.pin(&mut jobs).await? {
                        Ok(()) => Ok(jobs),
                        Err(e) => Err(format!("{path}: {e}")),
                    },
                    Err(e) => Err(e),
                };
                (wf.name.clone(), planned)
            }
        };
        let id = insert(state, t, &s, &name, &path, planned).await?;
        // at once: a later insert that fails must not leave this one unstarted
        after_insert(state, &s.settings, t, id).await?;
        ids.push(id);
    }
    if ids.is_empty() {
        return Ok(Created::Skipped(format!("no workflow in {} runs for this {}", forgust_workflows::DIR, event.name())));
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
        let mut refs: Vec<String> = vec![];
        for j in jobs.iter() {
            let mut own: Vec<&str> = j.steps.iter().filter_map(|s| s.kind.oci_pin().map(|(r, _)| r)).collect();
            own.sort_unstable();
            own.dedup();
            if own.len() > MAX_FUNCTIONS {
                return Ok(Err(format!("job `{}` uses {} functions from registries: at most {MAX_FUNCTIONS}", j.name, own.len())));
            }
            refs.extend(own.into_iter().map(str::to_owned));
        }
        refs.sort_unstable();
        refs.dedup();
        if refs.is_empty() {
            return Ok(Ok(()));
        }
        let new: Vec<&String> = refs.iter().filter(|r| !self.pinned.contains_key(*r)).collect();
        if !new.is_empty() && self.http.is_none() {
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
        let lookups: Vec<_> = new.into_iter().map(|r| self.lookup(r)).collect();
        let resolved: Vec<(String, anyhow::Result<Result<String, String>>)> =
            futures::stream::iter(lookups).buffer_unordered(4).collect().await;
        for (r, got) in resolved {
            self.pinned.insert(r, got?);
        }
        if let Some(Err(e)) = refs.iter().map(|r| &self.pinned[r]).find(|p| p.is_err()) {
            return Ok(Err(e.clone()));
        }
        for step in jobs.iter_mut().flat_map(|j| &mut j.steps) {
            if let Some((reference, digest)) = step.kind.oci_pin_mut()
                && let Some(Ok(d)) = self.pinned.get(reference)
            {
                digest.clone_from(d);
            }
        }
        Ok(Ok(()))
    }

    /// `r` and its digest now, or why it has none (an allowed source first).
    async fn lookup(&self, r: &String) -> (String, anyhow::Result<Result<String, String>>) {
        let sources = &self.state.cfg.ci.action_sources;
        let got = if forgust_runner_protocol::job::action_allowed(sources, r) {
            self.resolve(r).await
        } else {
            let list = sources.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ");
            Ok(Err(format!("`uses: {r}`: functions may only come from {list} on this instance")))
        };
        (r.clone(), got)
    }

    /// `r`'s digest now, or why it has none.
    async fn resolve(&self, r: &str) -> anyhow::Result<Result<String, String>> {
        let image = match forgust_oci::ImageRef::parse(r) {
            Ok(i) => i,
            Err(e) => return Ok(Err(format!("`uses: {r}`: {e}"))),
        };
        let ours = self.state.cfg.registry.enabled && crate::registry::host(self.state).eq_ignore_ascii_case(&image.registry);
        if ours {
            return Ok(crate::registry::pinned_digest(self.state, self.user, &image)
                .await?
                .ok_or_else(|| format!("`uses: {r}`: no such image in this instance's registry, or the pipeline's user can't pull it")));
        }
        if let Some(d) = &image.digest {
            return Ok(Ok(d.clone()));
        }
        let http = self.http.clone().context("no HTTP client")?;
        let c = credentials_for(&self.credentials, r).map(|c| forgust_oci::Credentials { username: c.username, password: c.password });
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
/// as inputs are its inputs; every variable stays a pipeline variable too
/// (as for `.gitlab-ci.yml`), so one `wf` doesn't declare isn't an error.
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

async fn insert(
    state: &AppState,
    t: &Trigger<'_>,
    s: &Setup,
    name: &str,
    file: &str,
    planned: Result<Vec<PlannedJob>, String>,
) -> anyhow::Result<i64> {
    let variables_enc = if t.variables.is_empty() { None } else { Some(state.secrets.encrypt_json(&t.variables)?) };
    let mut tx = state.db.begin().await?;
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
            auto_cancel: "conservative",
            auto_cancel_on_job_failure: "none",
            upstream_build_id: None,
            workflow: Some((name, file)),
        },
    )
    .await?;
    if let Ok(jobs) = &planned {
        let depth = depths(jobs);
        for (job, depth) in jobs.iter().zip(depth) {
            let spec = serde_json::json!({ SPEC_KEY: job });
            // workflows have no stages: no stage name, and a column per depth in
            // `needs` (pages group jobs by `stage_idx`)
            forgust_db::ci::insert_build(
                &mut *tx,
                NewBuild {
                    pipeline_id,
                    project_id: t.project_id,
                    name: &job.name,
                    stage: "",
                    stage_idx: depth,
                    status: "created",
                    when_: when_str(job.when),
                    allow_failure: job.allow_failure == AllowFailure::Yes,
                    needs: Some(&job.needs),
                    spec: &spec,
                    retry_max: i32::from(job.retry.max),
                    retry_when: &job.retry.when,
                    attempt: 1,
                    tags: &job.runs_on,
                    timeout_secs: job.timeout_secs.clamp(60, 30 * 86400) as i32,
                    user_id: t.user_id,
                    resource_group: None,
                },
            )
            .await?;
        }
    }
    tx.commit().await.context("pipeline not stored")?;
    Ok(pipeline_id)
}

async fn after_insert(state: &AppState, settings: &Settings, t: &Trigger<'_>, pipeline_id: i64) -> anyhow::Result<()> {
    let Some(pipeline) = forgust_db::ci::pipeline(&state.db, pipeline_id).await? else { return Ok(()) };
    state.events.publish(AppEvent::Pipeline { project_id: t.project_id, pipeline_id, status: pipeline.status.clone() });
    if pipeline.status == "failed" {
        crate::services::notify::pipeline_finished(state, &pipeline, "failed").await;
        return Ok(());
    }
    crate::ci::pipeline::process(state, pipeline_id).await?;
    if settings.auto_cancel_redundant && !t.tag && matches!(t.source, "push" | "merge_request_event") {
        crate::ci::pipeline::auto_cancel_redundant(state, pipeline_id).await?;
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
pub async fn runner_job(
    state: &AppState,
    runner: &forgust_db::ci::Runner,
    build: &Build,
    token: &str,
) -> anyhow::Result<forgust_runner_protocol::job::Job> {
    use forgust_runner_protocol::job::{EnvVar, JobId, ProjectRef};
    let db = &state.db;
    let planned = planned_job(build).context("not a workflow job")?;
    let pipeline = forgust_db::ci::pipeline(db, build.pipeline_id).await?.context("pipeline missing")?;
    let project = forgust_db::projects::find(db, build.project_id).await?.context("project missing")?;
    let workflow_file = pipeline.workflow_file.clone().unwrap_or_default();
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
    let settings_vars = crate::ci::settings_variables(state, &project, pipeline.protected).await?;

    let mut predefined = crate::ci::variables::pipeline_vars(
        state,
        &crate::ci::variables::PipelineInfo {
            project: &project,
            git_ref: &pipeline.git_ref,
            tag: pipeline.tag,
            sha: &pipeline.sha,
            before_sha: &pipeline.before_sha,
            source: &pipeline.source,
            protected: pipeline.protected,
            pipeline: Some(&pipeline),
            config_path: &workflow_file,
            user: user.as_ref(),
            commit: commit.as_ref(),
            mr: mr.as_ref(),
        },
    );
    predefined.extend(crate::ci::variables::job_vars(state, &project, build, runner, token));

    let var = |v: crate::ci::variables::Var| EnvVar { name: v.key, value: v.value, masked: v.masked, file: v.file };
    let mut env: Vec<EnvVar> = predefined.into_iter().map(var).collect();
    env.extend(planned.env.iter().cloned());
    // file variables are written out by the step agent
    env.extend(settings_vars.into_iter().map(var));
    env.extend(pipeline_vars.into_iter().map(|(name, value)| EnvVar { name, value, masked: false, file: false }));

    let cache_files = planned.cache_files.clone();
    let mut job =
        planned.into_job(JobId(build.id), pipeline.id, ProjectRef { id: project.id, path: project.full_path.clone() }, token.to_owned());
    // the runner's own limit may have shortened it at claim time
    job.timeout_secs = u64::try_from(build.timeout_secs).unwrap_or(job.timeout_secs);
    job.env = env;
    // private images and functions: Forgust's registry with the job token, others from DOCKER_AUTH_CONFIG
    let docker_auth = job.env.iter().rev().find(|e| e.name == "DOCKER_AUTH_CONFIG").map(|e| e.value.clone());
    let own_host = state.cfg.registry.enabled.then(|| crate::registry::host(state));
    let own = own_host.as_deref().map(|h| (h, token));
    job.registry_credentials = registry_credentials(own, docker_auth.as_deref());
    job.image.credentials = credentials_for(&job.registry_credentials, &job.image.name);
    for s in &mut job.services {
        s.image.credentials = credentials_for(&job.registry_credentials, &s.image.name);
    }
    job.action_sources = state.cfg.ci.action_sources.clone();
    resolve_transfers(state, &mut job, build, &pipeline, &cache_files).await?;
    Ok(job)
}

/// What only the server knows in transfer steps: the ids of the jobs whose
/// artifacts come down, and the cache keys (files hashed at the commit, then
/// scoped to whether the ref is protected).
async fn resolve_transfers(
    state: &AppState,
    job: &mut forgust_runner_protocol::job::Job,
    build: &Build,
    pipeline: &forgust_db::ci::Pipeline,
    cache_files: &[(String, Vec<String>)],
) -> anyhow::Result<()> {
    use forgust_runner_protocol::job::StepKind;
    let needs_ids = job.steps.iter().any(|s| matches!(s.kind, StepKind::DownloadArtifacts { .. }));
    let builds = if needs_ids { forgust_db::ci::builds_of_pipeline(&state.db, build.pipeline_id).await? } else { vec![] };
    // a cache's restore and save hash the same files: once
    let mut hashes: std::collections::HashMap<&[String], String> = std::collections::HashMap::new();
    for step in &mut job.steps {
        match &mut step.kind {
            StepKind::DownloadArtifacts { from } => {
                for f in from.iter_mut() {
                    // the latest try of that job (a retry replaces it)
                    f.id = builds.iter().filter(|b| b.name == f.name).map(|b| b.id).max().unwrap_or(0);
                }
                from.retain(|f| f.id != 0);
            }
            StepKind::RestoreCache(c) | StepKind::SaveCache(c) => {
                if let Some((_, files)) = cache_files.iter().find(|(id, _)| *id == step.id) {
                    let hash = match hashes.get(files.as_slice()) {
                        Some(h) => h.clone(),
                        None => {
                            let h = files_hash(state, build.project_id, &pipeline.sha, files).await?;
                            hashes.insert(files, h.clone());
                            h
                        }
                    };
                    c.key = if c.key.is_empty() { hash } else { format!("{}-{hash}", c.key) };
                }
                c.key = forgust_runner_protocol::transfer::scoped_cache_key(&c.key, pipeline.protected);
            }
            _ => {}
        }
    }
    Ok(())
}

/// A short hash of these files' contents at the commit (a missing file
/// counts as missing), for cache keys that change with them.
async fn files_hash(state: &AppState, project_id: i64, sha: &str, files: &[String]) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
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
