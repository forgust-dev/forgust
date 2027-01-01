//! The Docker executor, for Docker and rootless Podman.
//!
//! Per job: the images are pulled, the services start on a network of the
//! job's own and their health checks pass, then the job's container starts
//! (a job without services runs on the runner's network for such jobs, where
//! containers can't reach each other; on Podman, which can't keep them apart,
//! it gets a network of its own too)
//! with the step agent as its entrypoint. The agent is copied in through the
//! engine's API and spoken to over the container's attached stdin and stdout,
//! so nothing on this machine is bind-mounted: it works the same when the
//! runner itself runs in a container. The workspace is a volume of the job's.
//! A second one holds what its Docker actions see in `/github` (ADR-0029
//! amendment 10): those run beside the job's container when its agent asks,
//! on its network, and the runner relays what they print to the agent. A
//! Docker action's Dockerfile is built here: a repository's once per runner,
//! kept while the runner keeps that commit; a local one for its job.
//!
//! Everything a job creates is labelled with the runner and the job, and
//! removed by label when the job ends (and at start-up, for what a crash left,
//! the shared network included).
//!
//! Where jobs share a network, the runner's or the configured one, one may
//! start in a warm container ([`crate::pool`]): made and started ahead on
//! that network, its agent waiting for a job, labelled with the runner and a
//! label of its own. A job takes it (renamed as the job's, and moved to the
//! job's network when it has its own), and removes it and its volumes by that
//! label when it ends. A job that checks out gets its commit from the
//! runner's git mirror ([`crate::mirror`]) into the workspace before its
//! agent starts.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use bollard::Docker;
use bollard::auth::DockerCredentials;
use bollard::container::{AttachContainerResults, LogOutput};
use bollard::models::{
    ContainerCreateBody, EndpointSettings, ExecConfig, HostConfig, Mount, MountType, NetworkConnectRequest, NetworkCreateRequest,
    NetworkDisconnectRequest, NetworkingConfig, VolumeCreateRequest,
};
use bollard::query_parameters::{
    AttachContainerOptions, CreateContainerOptions, CreateImageOptions, DownloadFromContainerOptions, InspectContainerOptions,
    InspectImageOptions, KillContainerOptions, ListContainersOptions, ListImagesOptions, ListNetworksOptions, ListVolumesOptions,
    LogsOptions, RemoveContainerOptions, RemoveImageOptions, RemoveVolumeOptions, StartContainerOptions, StopContainerOptions,
    UploadToContainerOptions, WaitContainerOptions,
};
use forgust_runner_protocol::agent::{self, AgentJob, ContainerImage, ContainerRun, ToAgent};
use forgust_runner_protocol::job::{HealthCheck, Image, Job, JobId, Service, StepKind};
use forgust_runner_protocol::message::{CacheUsage, DiskUse, ExecutorKind, FailureReason, HostUsage, JobLimits, Phase};
use futures::{StreamExt, TryFutureExt};
use tracing::{debug, info, warn};

use crate::agent_session::{
    AgentOut, AgentOutput, CANCEL_GRACE, Failure, Place, Shared, SharedActions, ToStdin, agent_job, bounded, fail, lock, refused,
    seed_missed, system,
};
use crate::config::{self, PullPolicy};
use crate::context;
use crate::executor::{Cancel, Executor, JobResult, Log};
use crate::functions::Functions;
use crate::node::NodeRuntime;
use crate::pool::{Filled, Pool};

/// The bridge option that turns off traffic between a network's containers.
const ICC: &str = "com.docker.network.bridge.enable_icc";
const LABEL_RUNNER: &str = "dev.forgust.runner";
const LABEL_JOB: &str = "dev.forgust.job";
/// On a runner's volume holding its Node for JavaScript actions: the
/// digest of its files, and the runner. Not [`LABEL_RUNNER`]: the volume
/// outlives the runner's runs.
const LABEL_NODE: &str = "dev.forgust.node";
const LABEL_NODE_RUNNER: &str = "dev.forgust.node.runner";
/// After a Node volume couldn't be filled, how long jobs run without it.
const NODE_RETRY: Duration = Duration::from_secs(600);
/// A Docker action's container asked to stop: how long after SIGTERM it's killed.
const STOP_GRACE: i32 = 10;
/// On an image built from a repository's Docker action: its commit, and the
/// runner that keeps it (for its later jobs, while it has that commit).
const LABEL_ACTION: &str = "dev.forgust.action";
const LABEL_ACTION_RUNNER: &str = "dev.forgust.action.runner";
/// On a warm container and its volumes, beside [`LABEL_RUNNER`]: theirs
/// (`<runner>-<n>`), so they go by label, before and after a job takes them.
const LABEL_WARM: &str = "dev.forgust.warm";
/// How often warm containers no longer wanted go.
const WARM_SWEEP: Duration = Duration::from_secs(30);

pub struct DockerExecutor {
    inner: Arc<Inner>,
}

/// The machine the engine runs its jobs on.
enum EngineHost {
    Here,
    /// Reached over TCP: its size alone, when the engine says it.
    Remote(Option<HostUsage>),
}

struct Inner {
    docker: Docker,
    images: Arc<Images>,
    host: EngineHost,
    /// The engine can turn off traffic between a network's containers
    /// (Docker; not Podman), so jobs without services can share one.
    isolates: bool,
    /// The jobs' shared network: None until a job needed it, then whether it
    /// is this runner's own, with traffic between its containers off.
    shared_net: tokio::sync::Mutex<Option<bool>>,
    cfg: config::Docker,
    runner_id: i64,
    /// The agent's binary, copied into every job.
    /// The step agent, as the archive copied into each job's container.
    agent_tar: bytes::Bytes,
    nano_cpus: Option<i64>,
    /// `memory_mb`, in bytes.
    memory: Option<i64>,
    shared: Shared,
    /// The Node for JavaScript actions, if the runner has one.
    node: Option<NodeRuntime>,
    /// Its volume, as far as this run of the runner knows.
    node_state: tokio::sync::Mutex<NodeState>,
    /// The jobs that built a local Docker action's image: removed with them.
    local_images: std::sync::Mutex<HashSet<String>>,
    /// How many actions the cache had let go when their images were last
    /// looked at.
    actions_swept: std::sync::atomic::AtomicU64,
    /// Warm containers, when jobs can have them (`warm_idle_secs`, not on
    /// Podman).
    pool: Option<std::sync::Mutex<Pool<Warm, Waiting>>>,
    /// Warm containers made so far: their names' end.
    warm_made: std::sync::atomic::AtomicU64,
    warm_jobs: std::sync::Mutex<HashMap<JobId, WarmJob>>,
}

/// What a job has of the warm containers.
struct WarmJob {
    /// Its image, while the job counts for its demand: until it ends.
    image: Option<String>,
    /// The label of the warm container it took, removed with it.
    label: Option<String>,
}

/// A job waiting for a warm container being made.
struct Waiting {
    job: JobId,
    /// The image it pulled: made of another build of the tag, it isn't for it.
    image_id: String,
    /// None: the job makes its own.
    tx: tokio::sync::oneshot::Sender<Option<Warm>>,
}

/// A job's container, started, its agent waiting for its job.
struct Main {
    /// The image's user, who runs the steps.
    user: Option<String>,
    /// The Node volume it has.
    node: Option<String>,
    output: Pin<Box<dyn futures::Stream<Item = Result<LogOutput, bollard::errors::Error>> + Send>>,
    input: Pin<Box<dyn tokio::io::AsyncWrite + Send>>,
}

/// A container made ahead for the next job of its image.
struct Warm {
    name: String,
    /// Its own label, on it and its volumes: `LABEL_WARM=<runner>-<n>`.
    label: String,
    workspace: String,
    github: String,
    /// The image it was made of: a job that pulled another build of the tag
    /// doesn't take it.
    image_id: String,
    main: Main,
}

#[derive(Default)]
enum NodeState {
    #[default]
    Unknown,
    Ready,
    /// It couldn't be filled, then.
    Failed(std::time::Instant),
}

/// A Node volume's mount: read-only in jobs. The image's files at that path
/// never go into the volume (an engine copies them into an empty one by
/// default): a job's image could plant its own Node there.
fn node_mount(volume: &str, read_only: bool) -> Mount {
    volume_mount(volume, agent::NODE_PATH, read_only)
}

/// `volume` at `target`, without the image's files there copied into it
/// when it's empty.
fn volume_mount(volume: &str, target: &str, read_only: bool) -> Mount {
    Mount {
        target: Some(target.to_string()),
        source: Some(volume.to_string()),
        typ: Some(MountType::VOLUME),
        read_only: Some(read_only),
        volume_options: Some(bollard::models::MountVolumeOptions { no_copy: Some(true), ..Default::default() }),
        ..Default::default()
    }
}

impl DockerExecutor {
    /// Connect to the engine, load the agent, and remove what earlier runs of
    /// this runner left behind; the host's caches, functions and mirrors its own.
    pub async fn connect(cfg: &config::Config) -> Result<Self> {
        Self::connect_with(cfg, Shared::new(cfg)?).await
    }

    /// [`DockerExecutor::connect`], with the host's caches, functions and
    /// mirrors other executors of the runner share.
    pub async fn connect_with(cfg: &config::Config, shared: Shared) -> Result<Self> {
        let d = &cfg.docker;
        let docker = match &d.host {
            Some(h) if h.starts_with("unix://") => Docker::connect_with_unix(h, 120, bollard::API_DEFAULT_VERSION),
            Some(h) => Docker::connect_with_http(h, 120, bollard::API_DEFAULT_VERSION),
            None => Docker::connect_with_local_defaults(),
        }
        .context("connecting to Docker")?;
        let version = docker.version().await.context("Docker isn't reachable (is it running, and may this user use its socket?)")?;
        // netavark's bridges have no switch for traffic between their containers
        let podman = version.components.iter().flatten().any(|c| c.name.contains("Podman"));
        if podman && d.network_mode.is_none() {
            info!("Podman can't keep a network's containers apart: every job gets a network of its own");
        }
        let agent_path = match &d.agent {
            Some(p) => p.clone(),
            None => default_agent_path()?,
        };
        let agent = std::fs::read(&agent_path).with_context(|| format!("reading the step agent at {}", agent_path.display()))?;
        let nano_cpus = match &d.cpus {
            Some(c) => {
                let cpus: f64 = c.parse().with_context(|| format!("docker.cpus: `{c}` isn't a number"))?;
                Some((cpus * 1e9) as i64)
            }
            None => None,
        };
        info!(
            engine = version.version.as_deref().unwrap_or("?"),
            api = version.api_version.as_deref().unwrap_or("?"),
            agent = %agent_path.display(),
            slots = d.slots,
            "Docker executor ready"
        );
        let agent_tar = agent_tar(&agent).context("archiving the step agent")?.into();
        let node = NodeRuntime::find(cfg.node_dir.as_deref()).context("the Node for JavaScript actions")?;
        match &node {
            Some(n) => info!(version = %n.version, dir = %n.dir.display(), "Node for JavaScript actions"),
            None => warn!("no Node for JavaScript actions (`node_dir`): jobs that use one fail"),
        }
        // empty when it doesn't tell
        let arch = version.arch.clone().unwrap_or_default();
        let images = Arc::new(Images::new(docker.clone(), arch, d.pull_policy));
        let host = engine_host(&docker, d.host.as_deref(), &shared).await;
        let inner = Inner {
            docker,
            images,
            host,
            isolates: !podman,
            shared_net: Default::default(),
            cfg: d.clone(),
            runner_id: cfg.runner_id,
            agent_tar,
            nano_cpus,
            memory: d.memory_mb.map(|m| (m * 1024 * 1024) as i64),
            shared,
            node,
            node_state: Default::default(),
            local_images: Default::default(),
            actions_swept: Default::default(),
            pool: (d.warm_idle_secs > 0 && !podman)
                .then(|| std::sync::Mutex::new(Pool::new(Duration::from_secs(d.warm_idle_secs), d.slots as usize))),
            warm_made: Default::default(),
            warm_jobs: Default::default(),
        };
        let label = format!("{LABEL_RUNNER}={}", cfg.runner_id);
        inner.remove_labelled(&label).await;
        inner.remove_images(&label, |_| false).await;
        inner.remove_old_action_images().await;
        inner.remove_old_node_volumes().await;
        let inner = Arc::new(inner);
        if inner.pool.is_some() {
            tokio::spawn(sweep_warm(Arc::downgrade(&inner)));
        }
        Ok(Self { inner })
    }

    /// Remove all this runner has on the engine, the jobs' network too: it
    /// won't run again soon.
    pub(crate) async fn clear(&self) {
        self.inner.remove_labelled(&format!("{LABEL_RUNNER}={}", self.inner.runner_id)).await;
    }
}

/// Where the engine's jobs run. On this machine: the disk they fill is
/// watched from now on.
async fn engine_host(docker: &Docker, address: Option<&str>, shared: &Shared) -> EngineHost {
    let info = docker
        .info()
        .await
        .inspect_err(|e| warn!(error = %e, "the engine doesn't describe its machine: the runner page won't say how full its disk is"))
        .ok();
    // over TCP it may be on any machine, one just like this one included
    if address.is_some_and(|a| !a.starts_with("unix://")) {
        return EngineHost::Remote(info.and_then(|i| {
            let (cpus, memory_bytes) = (u32::try_from(i.ncpu?).ok()?, u64::try_from(i.mem_total?).ok()?);
            Some(HostUsage { cpus, memory_bytes, ..HostUsage::default() })
        }));
    }
    let Some(info) = info else { return EngineHost::Here };
    // in a container the engine's folder isn't there, but the container's own
    // files are in it
    let root = info.docker_root_dir.map(PathBuf::from).filter(|r| r.is_dir());
    if let Some(folder) = root.or_else(|| crate::host::in_container().then(|| "/".into())) {
        shared.host.add(DiskUse::Jobs, folder);
    }
    EngineHost::Here
}

/// Every [`WARM_SWEEP`], while the executor lives: warm containers no
/// longer wanted go, missing ones are made.
async fn sweep_warm(inner: std::sync::Weak<Inner>) {
    let mut tick = tokio::time::interval(WARM_SWEEP);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(inner) = inner.upgrade() else { return };
        let gone = inner.pool.as_ref().map(|p| p.lock().unwrap_or_else(|e| e.into_inner()).expire(std::time::Instant::now()));
        for w in gone.unwrap_or_default() {
            inner.remove_warm(w).await;
        }
        inner.refill();
    }
}

/// A job's service's container.
fn service_container(prefix: &str, s: &Service) -> String {
    format!("{prefix}-svc-{}", sanitize(&s.name))
}

/// The agent at [`agent::AGENT_PATH`], as an archive to upload.
fn agent_tar(agent: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut b = tar::Builder::new(Vec::new());
    let mut dir = tar::Header::new_gnu();
    dir.set_entry_type(tar::EntryType::Directory);
    dir.set_mode(0o755);
    dir.set_size(0);
    dir.set_cksum();
    b.append_data(&mut dir, "forgust/", std::io::empty())?;
    let mut file = tar::Header::new_gnu();
    file.set_mode(0o755);
    file.set_size(agent.len() as u64);
    file.set_cksum();
    b.append_data(&mut file, agent::AGENT_PATH.trim_start_matches('/'), agent)?;
    b.into_inner()
}

/// Copy the agent's [`agent::OUT_FILE`] of `container` to `tx`, through
/// the archive API (twenty times what the container's stdout moves): it
/// comes as a tar holding that one file.
async fn read_out_file(docker: &Docker, container: &str, tx: tokio::sync::mpsc::Sender<bytes::Bytes>) -> Result<()> {
    use bollard::query_parameters::DownloadFromContainerOptions;
    let stream = docker
        .download_from_container(container, Some(DownloadFromContainerOptions { path: agent::OUT_FILE.to_string() }))
        .map(|r| r.map_err(std::io::Error::other));
    let reader = tokio_util::io::SyncIoBridge::new(tokio_util::io::StreamReader::new(stream));
    tokio::task::spawn_blocking(move || unwrap_one_file(reader, &tx)).await.context("reading the archive")?
}

/// The content of the one regular file of the tar `r`, in chunks to `tx`.
/// An archive of anything else is refused. Blocking.
fn unwrap_one_file(r: impl std::io::Read, tx: &tokio::sync::mpsc::Sender<bytes::Bytes>) -> Result<()> {
    let mut archive = tar::Archive::new(r);
    let mut entry = archive.entries()?.next().context("the archive is empty")??;
    anyhow::ensure!(entry.header().entry_type().is_file(), "the archive holds no file");
    crate::transfer::copy_chunks(&mut entry, tx)?;
    Ok(())
}

fn default_agent_path() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("finding this binary")?;
    Ok(exe.with_file_name("forgust-runner-agent"))
}

impl Executor for DockerExecutor {
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Docker
    }

    fn slots(&self) -> u32 {
        self.inner.cfg.slots
    }

    /// The agent's grace for `when: always` steps, then the containers,
    /// network and volume to remove.
    fn stop_grace(&self) -> Duration {
        CANCEL_GRACE + Duration::from_secs(15)
    }

    fn cache_usage(&self) -> Option<CacheUsage> {
        Some(self.inner.shared.cache_usage())
    }

    fn limits(&self) -> JobLimits {
        JobLimits {
            cpu_millis: self.inner.nano_cpus.and_then(|n| u32::try_from(n / 1_000_000).ok()),
            memory_bytes: self.inner.memory.and_then(|m| u64::try_from(m).ok()),
        }
    }

    fn host_usage(&self) -> Option<HostUsage> {
        match &self.inner.host {
            EngineHost::Here => self.inner.shared.host.usage(),
            EngineHost::Remote(size) => size.clone(),
        }
    }

    fn shutdown(&self) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let inner = self.inner.clone();
        Box::pin(async move { inner.drain_warm().await })
    }

    fn run(&self, job: Job, log: Log, cancel: Cancel) -> Pin<Box<dyn Future<Output = JobResult> + Send>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let label = format!("{LABEL_JOB}={}", job.id);
            let result = bounded(&job, &log, inner.job(&job, &log, cancel)).await;
            // the result goes out now, if it didn't before its caches were
            // saved, and the slot is free once nothing of the job runs:
            // removing a big workspace takes seconds, and so does sending a
            // shared cache
            inner.finished(job.id, &result, &log);
            let taken = inner.warm_jobs.lock().unwrap_or_else(|e| e.into_inner()).remove(&job.id).and_then(|w| w.label);
            let labels: Vec<&str> = std::iter::once(label.as_str()).chain(taken.as_deref()).collect();
            futures::future::join_all(labels.iter().map(|l| inner.remove_containers(l))).await;
            log.slot_free();
            inner.refill();
            let cleanup = async {
                futures::future::join_all(labels.iter().map(|l| inner.remove_networks_and_volumes(l))).await;
                let built = inner.local_images.lock().unwrap_or_else(|e| e.into_inner()).remove(&job.id.to_string());
                if built {
                    inner.remove_images(&label, |_| false).await;
                }
                // what the cache let go of actions: their images go too
                let removed = inner.shared.transfers.actions_removed();
                if inner.actions_swept.swap(removed, std::sync::atomic::Ordering::Relaxed) != removed {
                    inner.remove_old_action_images().await;
                }
            };
            futures::join!(cleanup, inner.shared.transfers.late_uploads(job.id));
            result
        })
    }
}

/// Where a job runs: its containers' names' start, its network, its volumes.
struct JobPlace {
    prefix: String,
    network: String,
    workspace: String,
    /// What its Docker actions see in `/github`, when it has action steps.
    github: Option<String>,
}

/// A job's container, for its agent's session.
struct DockerPlace<'a> {
    inner: &'a Inner,
    job: &'a Job,
    at: &'a JobPlace,
    /// The job's container.
    name: String,
    /// The Docker action's container running, and how many ran.
    running: Option<Running>,
    actions: usize,
}

impl Place for DockerPlace<'_> {
    fn read_out(&self, tx: tokio::sync::mpsc::Sender<bytes::Bytes>) -> futures::future::BoxFuture<'static, Result<()>> {
        let (docker, name) = (self.inner.docker.clone(), self.name.clone());
        Box::pin(async move { read_out_file(&docker, &name, tx).await })
    }

    async fn container(
        &mut self,
        run: ContainerRun,
        pulls: &mut crate::functions::JobPulls,
        actions: &SharedActions,
        to_agent: &tokio::sync::mpsc::Sender<ToStdin>,
        log: &Log,
    ) {
        if self.running.as_ref().is_some_and(|r| !r.task.0.is_finished()) {
            log.line("\x1b[31;1mA container still runs: a job runs one at a time\x1b[0m");
            let _ = to_agent.send(ToStdin::Line(ToAgent::ContainerEnded { id: run.id, exit_code: None })).await;
            return;
        }
        self.actions += 1;
        let name = format!("{}-action-{}", self.at.prefix, self.actions);
        let want = self.inner.want(self.job, &run.image, pulls, actions, self.actions);
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let id = run.id;
        let task =
            self.inner.action_container(self.job, self.at, name, run, want, (actions.clone(), stopped), to_agent.clone(), log.clone());
        self.running = Some(Running { id, task: AbortOnDrop(task), stop });
    }

    fn stop_container(&mut self, id: u32) {
        // its task stops it, or doesn't start it
        if let Some(r) = self.running.as_ref().filter(|r| r.id == id) {
            let _ = r.stop.send(true);
        }
    }

    fn finished(&self, result: &JobResult, log: &Log) {
        self.inner.finished(self.job.id, result, log);
    }

    async fn kill(&self) {
        let _ = self.inner.docker.kill_container(&self.name, None::<KillContainerOptions>).await;
    }

    /// The container ended without the agent's word: what the engine knows.
    async fn ended(&mut self) -> Failure {
        let state = self.inner.docker.inspect_container(&self.name, None::<InspectContainerOptions>).await.ok().and_then(|c| c.state);
        if state.as_ref().and_then(|s| s.oom_killed).unwrap_or(false) {
            return fail(FailureReason::ScriptFailure, "the job's container ran out of memory and was killed");
        }
        let code = state.as_ref().and_then(|s| s.exit_code);
        system(format!("the job's container stopped unexpectedly (exit code {})", code.map_or("unknown".into(), |c| c.to_string())))
    }
}

/// The Docker action's container being run: the agent's id for it, its
/// task (aborted with the job, however that ends), and what stops it.
struct Running {
    id: u32,
    task: AbortOnDrop,
    stop: tokio::sync::watch::Sender<bool>,
}

/// A task aborted when dropped: it never outlives what started it.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A Docker action's image, as decided before its container's task starts.
enum Want {
    /// Pulled (unless the pull policy says it's there): `report`, the
    /// reference whose digest the server hears of, the first time in the job.
    Pull { image: Image, report: Option<String> },
    /// `dockerfile` in `context` (the runner's copy of a repository's
    /// action) built as `tag`, kept for the runner's later jobs.
    Build { commit: String, context: PathBuf, dockerfile: String, tag: String },
    /// `dockerfile` in `folder` of the job's container (in the workspace)
    /// built as `tag`, for the job; `key`, its path there.
    BuildLocal { key: String, folder: String, dockerfile: String, tag: String },
    /// An image built earlier in the job.
    Built(String),
}

impl Inner {
    fn labels(&self, job: &Job) -> HashMap<String, String> {
        HashMap::from([(LABEL_RUNNER.to_string(), self.runner_id.to_string()), (LABEL_JOB.to_string(), job.id.to_string())])
    }

    async fn job(self: &Arc<Self>, job: &Job, log: &Log, mut cancel: Cancel) -> Result<JobResult, Failure> {
        log.phase(Phase::Prepare);
        log.line(&format!("\x1b[1mRunning with forgust-runner {} (Docker executor)\x1b[0m", env!("CARGO_PKG_VERSION")));

        // the server sends a job without an image to a host executor only
        let Some(image) = &job.image else {
            return Err(fail(FailureReason::RunnerConfigurationError, "the job has no image: only a host runner's shell runs it"));
        };
        log.phase(Phase::ImagePull);
        // at once: the job waits for the slowest, not for the sum; the
        // mirror's fetch meanwhile
        let services = futures::future::try_join_all(job.services.iter().map(|s| self.images.pull(&s.image, log)));
        let pulls = futures::future::try_join(self.images.pull(image, log), services);
        let seeding = self.shared.seed(job, log);
        let (pulled, seed) = tokio::select! {
            r = async { futures::join!(pulls, seeding) } => r,
            () = cancel.cancelled() => return Ok(JobResult::canceled()),
        };
        let (main_image, service_images) = pulled?;

        let prefix = format!("forgust-job-{}", job.id);
        let name = format!("{prefix}-main");
        // what Docker actions see in `/github`: only an action step may run one
        let actions = job.steps.iter().any(|s| matches!(s.kind, StepKind::Action(_)));
        let (warm, network) = futures::join!(self.take_warm(job, image, &main_image, &name), self.job_network(job, &prefix));
        let (network, own_network) = network?;
        // the job's container couldn't be made: its services needn't be healthy
        let gave_up = tokio::sync::Notify::new();
        let place = async {
            // a warm container waits on the shared network: on to the job's own,
            // where its services are
            let warm = match warm {
                Some(w) if own_network => self.move_warm(job, w, &name, &network).await,
                w => w,
            };
            let (workspace, github, main) = match warm {
                Some(w) => {
                    log.line("Using a container started ahead for this image");
                    (w.workspace, actions.then_some(w.github), w.main)
                }
                None => {
                    let volume = format!("{prefix}-workspace");
                    let github = actions.then(|| format!("{prefix}-github"));
                    futures::future::try_join_all(std::iter::once(&volume).chain(&github).map(|v| async move {
                        self.docker
                            .create_volume(VolumeCreateRequest {
                                name: Some(v.clone()),
                                labels: Some(self.labels(job)),
                                ..Default::default()
                            })
                            .await
                            .map_err(|e| system(format!("creating the job's volume {v}: {e}")))
                    }))
                    .await?;
                    let main =
                        self.make_main(&name, &main_image, &network, &volume, github.as_deref(), self.labels(job), Some(log)).await?;
                    (volume, github, main)
                }
            };
            // the runner's copy of the repository
            let seeded = match seed {
                Some(s) => self.upload_tar(&name, agent::WORKSPACE, |tx| s.send(tx)).await.map_err(|e| seed_missed(log, e)).is_ok(),
                None => false,
            };
            Ok((workspace, github, main, seeded))
        }
        .inspect_err(|_: &Failure| gave_up.notify_one());
        // whether they're healthy, or not waited for: the job was canceled,
        // or has no container
        let services = async {
            let start = job
                .services
                .iter()
                .zip(&service_images)
                .map(|(s, image)| self.start_service(job, s, image, &prefix, &network, own_network, log));
            futures::future::join_all(start).await.into_iter().collect::<Result<(), _>>()?;
            for s in &job.services {
                if let Some(h) = &s.health {
                    tokio::select! {
                        r = self.wait_healthy(s, h, &prefix, log) => r?,
                        () = cancel.cancelled() => return Ok(false),
                        () = gave_up.notified() => return Ok(false),
                    }
                }
            }
            log.phase(Phase::ContainerStart);
            Ok(true)
        };
        if !job.services.is_empty() {
            log.phase(Phase::Services);
        }
        // the job's container is made while its services start and become
        // healthy, its agent waiting for them; neither is dropped half made,
        // what the engine still made of it would stay
        let (healthy, placed) = futures::join!(services, place);
        let healthy = healthy?;
        let (workspace, github, main, seeded) = placed?;
        if !healthy {
            return Ok(JobResult::canceled());
        }
        let at = JobPlace { prefix, network, workspace, github };
        self.run_agent(job, &at, log, &mut cancel, main, seeded).await
    }

    /// The network of the job's containers, and whether it's its own: the
    /// configured one; without services to reach by alias, the shared one,
    /// which spares creating and removing one; else one made for it.
    async fn job_network(&self, job: &Job, prefix: &str) -> Result<(String, bool), Failure> {
        if let Some(mode) = &self.cfg.network_mode {
            return Ok((mode.clone(), false));
        }
        if job.services.is_empty()
            && self.isolates
            && let Some(name) = self.shared_network().await?
        {
            return Ok((name, false));
        }
        let name = format!("{prefix}-net");
        self.docker
            .create_network(NetworkCreateRequest { name: name.clone(), labels: Some(self.labels(job)), ..Default::default() })
            .await
            .map_err(|e| system(format!("creating the job's network: {e}")))?;
        Ok((name, true))
    }

    /// The job ended as `result`, which goes out.
    fn finished(&self, job: JobId, result: &JobResult, log: &Log) {
        // done with its image, before its result goes out: a job that
        // follows it at once (its pipeline's next) isn't one more of the
        // image running beside it, which the pool would keep ready for
        let image = self.warm_jobs.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&job).and_then(|w| w.image.take());
        if let (Some(pool), Some(image)) = (&self.pool, image) {
            pool.lock().unwrap_or_else(|e| e.into_inner()).ended(&image, std::time::Instant::now());
        }
        log.finished(result.clone());
    }

    /// The warm container `w`, taken by the job as `name`, moved from the
    /// shared network to `network`, the job's own: it's then on that one alone, as
    /// one made for the job. None when it can't be: the job makes its own.
    async fn move_warm(&self, job: &Job, w: Warm, name: &str, network: &str) -> Option<Warm> {
        let connect = NetworkConnectRequest { container: name.to_owned(), ..Default::default() };
        let leave = NetworkDisconnectRequest { container: name.to_owned(), force: None };
        let moved = async {
            self.docker.disconnect_network(&self.shared_network_name(), leave).await?;
            self.docker.connect_network(network, connect).await
        };
        match moved.await {
            Ok(()) => Some(w),
            Err(e) => {
                warn!(job = %job.id, error = %e, "a warm container can't join the job's network");
                self.give_up_warm(job, w).await;
                None
            }
        }
    }

    /// The job makes its own container after all: `w`, taken for it, goes.
    async fn give_up_warm(&self, job: &Job, w: Warm) {
        if let Some(w) = self.warm_jobs.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&job.id) {
            w.label = None;
        }
        self.remove_warm(w).await;
    }

    /// A warm container of the job's image (as pulled for it), renamed
    /// `name`, noted as the job's (it goes with the job, however that
    /// ends); the job counts for the image's demand either way. Those made
    /// of another build of its tag go. A job that asks for a platform has
    /// none, nor counts: they are made for the engine's own.
    async fn take_warm(self: &Arc<Self>, job: &Job, image: &Image, local: &LocalImage, name: &str) -> Option<Warm> {
        let pool = self.pool.as_ref().filter(|_| local.platform.is_none())?;
        let image = with_tag(&image.name);
        let (tx, being_made) = tokio::sync::oneshot::channel();
        let (taken, stale, waits) = {
            let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
            let (taken, stale) = pool.start(&image, std::time::Instant::now(), |w| w.image_id == local.id);
            let waits = taken.is_none() && pool.wait(&image, Waiting { job: job.id, image_id: local.id.clone(), tx });
            // noted before the pool is let go: what it waits for is handed to a job noted here
            let label = taken.as_ref().map(|w| w.label.clone());
            self.warm_jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(job.id, WarmJob { image: Some(image), label });
            (taken, stale, waits)
        };
        if !stale.is_empty() {
            let inner = self.clone();
            tokio::spawn(async move { futures::future::join_all(stale.into_iter().map(|w| inner.remove_warm(w))).await });
        }
        // the next job of the image finds one too
        self.refill();
        let w = if waits { being_made.await.ok().flatten()? } else { taken? };
        // its agent may be gone (the engine restarted): the job makes its own
        let renamed =
            self.docker.rename_container(&w.name, bollard::query_parameters::RenameContainerOptions { name: name.to_owned() }).await;
        if let Err(e) = &renamed {
            warn!(container = %w.name, error = %e, "a warm container can't be used");
        }
        if renamed.is_err() || !self.running(name).await {
            self.give_up_warm(job, w).await;
            return None;
        }
        Some(w)
    }

    /// Make the warm containers the pool asks for, in the background.
    fn refill(self: &Arc<Self>) {
        let Some(pool) = &self.pool else { return };
        let wanted = pool.lock().unwrap_or_else(|e| e.into_inner()).wanted(std::time::Instant::now());
        for image in wanted {
            let inner = self.clone();
            tokio::spawn(async move {
                let made = match inner.make_warm(&image).await {
                    Ok(w) => Some(w),
                    Err(e) => {
                        debug!(%image, error = %e.message, "couldn't make a warm container");
                        None
                    }
                };
                let Some(pool) = &inner.pool else { return };
                let filled = pool.lock().unwrap_or_else(|e| e.into_inner()).filled(&image, made);
                match filled {
                    Filled::Kept => {}
                    Filled::For(job, made) => inner.hand_over(job, made).await,
                    Filled::Late(w) => {
                        inner.remove_warm(w).await;
                        pool.lock().unwrap_or_else(|e| e.into_inner()).filled(&image, None);
                    }
                }
            });
        }
    }

    /// The warm container a job waited for, to it: noted as the job's first,
    /// so that it goes with the job even if that ended meanwhile. One it can't
    /// have (none made, of another build of the tag, the job gone) goes.
    async fn hand_over(&self, to: Waiting, made: Option<Warm>) {
        let fits = made.as_ref().is_some_and(|w| w.image_id == to.image_id);
        let theirs = fits
            && match self.warm_jobs.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&to.job) {
                Some(job) => {
                    job.label = made.as_ref().map(|w| w.label.clone());
                    true
                }
                None => false,
            };
        let (given, gone) = if theirs { (made, None) } else { (None, made) };
        let _ = to.tx.send(given);
        if let Some(w) = gone {
            self.remove_warm(w).await;
        }
    }

    /// A container of `image` (pulled already), on the configured network,
    /// else the shared one, with a workspace and a `/github` volume,
    /// started: its agent waits.
    async fn make_warm(&self, image: &str) -> Result<Warm, Failure> {
        let network = match &self.cfg.network_mode {
            Some(mode) => mode.clone(),
            None => self.shared_network().await?.ok_or_else(|| system("no shared network"))?,
        };
        let found = self.images.inspect(image, None).await.ok_or_else(|| system(format!("{image} isn't on this runner")))?;
        let local = self.images.local(image, None, Some(found)).await;
        let n = self.warm_made.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("forgust-warm-{}-{n}", self.runner_id);
        let own = format!("{}-{n}", self.runner_id);
        let label = format!("{LABEL_WARM}={own}");
        let labels = HashMap::from([(LABEL_RUNNER.to_string(), self.runner_id.to_string()), (LABEL_WARM.to_string(), own)]);
        let (workspace, github) = (format!("{name}-workspace"), format!("{name}-github"));
        let made = async {
            futures::future::try_join_all([&workspace, &github].map(|v| {
                let request = VolumeCreateRequest { name: Some(v.clone()), labels: Some(labels.clone()), ..Default::default() };
                async move { self.docker.create_volume(request).await.map_err(|e| system(format!("creating volume {v}: {e}"))) }
            }))
            .await?;
            self.make_main(&name, &local, &network, &workspace, Some(&github), labels.clone(), None).await
        }
        .await;
        match made {
            Ok(main) => Ok(Warm { name, label, workspace, github, image_id: local.id, main }),
            Err(f) => {
                self.remove_labelled(&label).await;
                Err(f)
            }
        }
    }

    /// A warm container and its volumes, removed by their label.
    async fn remove_warm(&self, w: Warm) {
        drop(w.main);
        self.remove_labelled(&w.label).await;
    }

    /// The warm containers, removed: the runner stops.
    async fn drain_warm(&self) {
        let Some(pool) = &self.pool else { return };
        let all = pool.lock().unwrap_or_else(|e| e.into_inner()).drain();
        futures::future::join_all(all.into_iter().map(|w| self.remove_warm(w))).await;
        // those being made remove themselves once made: waited for, a while
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while pool.lock().unwrap_or_else(|e| e.into_inner()).filling() > 0 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The network of jobs without services: traffic between its containers
    /// is off, so they reach the outside, not each other. Made by the first
    /// job that needs it, then kept; None when a network of that name isn't
    /// this runner's or lets containers talk (made by hand, or left over):
    /// each job then gets its own.
    async fn shared_network(&self) -> Result<Option<String>, Failure> {
        let name = self.shared_network_name();
        let mut state = self.shared_net.lock().await;
        if let Some(usable) = *state {
            return Ok(usable.then_some(name));
        }
        let label = (LABEL_RUNNER.to_string(), self.runner_id.to_string());
        let request = NetworkCreateRequest {
            name: name.clone(),
            // the runner's label only: a job's removal leaves it, the start-up sweep doesn't
            labels: Some(HashMap::from([label.clone()])),
            options: Some(HashMap::from([(ICC.to_string(), "false".to_string())])),
            ..Default::default()
        };
        let usable = match self.docker.create_network(request).await {
            Ok(_) => true,
            Err(bollard::errors::Error::DockerResponseServerError { status_code: 409, .. }) => {
                let n = self.docker.inspect_network(&name, None).await.map_err(|e| system(format!("inspecting the jobs' network: {e}")))?;
                let ours = n.labels.unwrap_or_default().get(&label.0) == Some(&label.1)
                    && n.options.unwrap_or_default().get(ICC).map(String::as_str) == Some("false");
                if !ours {
                    warn!(network = %name, "a network of that name isn't this runner's, or lets its containers talk: each job gets its own");
                }
                ours
            }
            Err(e) => return Err(system(format!("creating the jobs' network: {e}"))),
        };
        *state = Some(usable);
        Ok(usable.then_some(name))
    }

    fn shared_network_name(&self) -> String {
        format!("forgust-runner-{}-jobs", self.runner_id)
    }

    #[expect(clippy::too_many_arguments)]
    async fn start_service(
        &self,
        job: &Job,
        s: &Service,
        image: &LocalImage,
        prefix: &str,
        network: &str,
        own_network: bool,
        log: &Log,
    ) -> Result<(), Failure> {
        let name = service_container(prefix, s);
        let mut aliases = vec![s.name.clone()];
        aliases.extend(s.aliases.iter().cloned());
        log.line(&format!("Starting service {} ({})", s.name, s.image.name));
        let networking = own_network.then(|| NetworkingConfig {
            endpoints_config: Some(HashMap::from([(
                network.to_string(),
                EndpointSettings { aliases: Some(aliases), ..Default::default() },
            )])),
        });
        let body = ContainerCreateBody {
            image: Some(image.id.clone()),
            env: Some(s.env.iter().map(|e| format!("{}={}", e.name, e.value)).collect()),
            cmd: s.command.clone(),
            entrypoint: s.image.entrypoint.clone(),
            labels: Some(self.labels(job)),
            host_config: Some(HostConfig { network_mode: Some(network.to_string()), ..Default::default() }),
            networking_config: networking,
            ..Default::default()
        };
        let options = image.container(&name);
        self.docker.create_container(Some(options), body).await.map_err(|e| system(format!("creating service {}: {e}", s.name)))?;
        self.docker
            .start_container(&name, None::<StartContainerOptions>)
            .await
            .map_err(|e| system(format!("starting service {}: {e}", s.name)))?;
        Ok(())
    }

    /// Run the service's check until it passes; fail the job if it never does.
    async fn wait_healthy(&self, s: &Service, h: &HealthCheck, prefix: &str, log: &Log) -> Result<(), Failure> {
        let name = service_container(prefix, s);
        let start = tokio::time::Instant::now();
        let timeout = Duration::from_millis(h.timeout_ms.max(100));
        let mut checks = HealthWait::new(h);
        log.line(&format!("Waiting for service {} to be healthy", s.name));
        loop {
            let from = start.elapsed();
            let passed = match tokio::time::timeout(timeout, self.exec_ok(&name, &h.command)).await {
                Ok(Ok(ok)) => ok,
                Ok(Err(e)) => {
                    // the service stopped: no point in waiting
                    if !self.running(&name).await {
                        let logs = self.tail(&name).await;
                        return Err(fail(
                            FailureReason::ServiceUnhealthy,
                            format!("service {} stopped before it was healthy ({e}). Its last output:\n{logs}", s.name),
                        ));
                    }
                    false
                }
                Err(_) => false,
            };
            if passed {
                log.line(&format!("Service {} is healthy", s.name));
                return Ok(());
            }
            let wait = checks.failed(from, start.elapsed());
            let failures = checks.failures;
            if failures > h.retries {
                let logs = self.tail(&name).await;
                return Err(fail(
                    FailureReason::ServiceUnhealthy,
                    format!(
                        "service {} never became healthy (`{}` failed {failures} times). Its last output:\n{logs}",
                        s.name,
                        h.command.join(" ")
                    ),
                ));
            }
            tokio::time::sleep(wait).await;
        }
    }

    /// Run `cmd` in container `name`: whether it exited 0.
    async fn exec_ok(&self, name: &str, cmd: &[String]) -> Result<bool> {
        let exec = self
            .docker
            .create_exec(
                name,
                ExecConfig { cmd: Some(cmd.to_vec()), attach_stdout: Some(true), attach_stderr: Some(true), ..Default::default() },
            )
            .await?;
        if let bollard::exec::StartExecResults::Attached { mut output, .. } = self.docker.start_exec(&exec.id, None).await? {
            while output.next().await.is_some() {}
        }
        Ok(self.docker.inspect_exec(&exec.id).await?.exit_code == Some(0))
    }

    async fn running(&self, name: &str) -> bool {
        match self.docker.inspect_container(name, None::<InspectContainerOptions>).await {
            Ok(c) => c.state.and_then(|s| s.running).unwrap_or(false),
            Err(_) => false,
        }
    }

    /// The last lines a container printed.
    async fn tail(&self, name: &str) -> String {
        let options = LogsOptions { stdout: true, stderr: true, tail: "50".into(), ..Default::default() };
        let mut out = Vec::new();
        let mut logs = self.docker.logs(name, Some(options));
        while let Some(Ok(chunk)) = logs.next().await {
            out.extend_from_slice(&chunk.into_bytes());
        }
        String::from_utf8_lossy_owned(out)
    }

    /// Container `name` of `image` on `network`, with the workspace and
    /// `/github` volumes, the agent copied in, attached, started.
    #[expect(clippy::too_many_arguments)]
    async fn make_main(
        &self,
        name: &str,
        image: &LocalImage,
        network: &str,
        workspace: &str,
        github: Option<&str>,
        labels: HashMap<String, String>,
        log: Option<&Log>,
    ) -> Result<Main, Failure> {
        // the image's user runs the steps; the agent starts as root to hand it the workspace
        let image_user = image.user.clone().filter(|u| !u.is_empty() && !matches!(u.as_str(), "root" | "0" | "0:0" | "root:root"));
        let mut mounts = vec![Mount {
            target: Some(agent::WORKSPACE.to_string()),
            source: Some(workspace.to_string()),
            typ: Some(MountType::VOLUME),
            ..Default::default()
        }];
        mounts.extend(github.map(|g| volume_mount(g, agent::GITHUB_DIR, false)));
        // the runner's Node is the engine's architecture's
        let foreign = image.platform.as_deref().filter(|p| !self.images.arch.is_empty() && platform_parts(p).1 != self.images.arch);
        let node_volume = match foreign {
            None => self.node_volume(image, log).await,
            Some(p) => {
                if let (Some(log), true, true) = (log, github.is_some(), self.node.is_some()) {
                    log.line(&format!("\x1b[33;1mJavaScript actions can't run in this job: the runner's Node isn't built for {p}\x1b[0m"));
                }
                None
            }
        };
        if let Some(node) = &node_volume {
            mounts.push(node_mount(node, true));
        }
        let body = ContainerCreateBody {
            user: image_user.as_ref().map(|_| "0:0".to_string()),
            image: Some(image.id.clone()),
            entrypoint: Some(vec![agent::AGENT_PATH.to_string()]),
            cmd: Some(vec![]),
            working_dir: Some(agent::WORKSPACE.to_string()),
            labels: Some(labels),
            open_stdin: Some(true),
            stdin_once: Some(true),
            attach_stdin: Some(true),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            tty: Some(false),
            host_config: Some(self.host(network, mounts)),
            ..Default::default()
        };
        let options = image.container(name);
        let shared = self.shared_network_name();
        let mut retried = false;
        let AttachContainerResults { output, input } = loop {
            let (what, e) = match self.create_and_start(name, options.clone(), body.clone()).await {
                Ok(streams) => break streams,
                Err(failed) => failed,
            };
            // the shared network was removed meanwhile (`docker network prune`): made again,
            // once, and the container with it
            if retried || network != shared || !network_missing(&e) {
                return Err(system(format!("{what}: {e}")));
            }
            warn!(network = %shared, error = %e, "the jobs' network is gone: made again");
            retried = true;
            let remove = RemoveContainerOptions { force: true, v: true, ..Default::default() };
            match self.docker.remove_container(name, Some(remove)).await {
                // there is none when creating it is what failed
                Ok(()) | Err(bollard::errors::Error::DockerResponseServerError { status_code: 404, .. }) => {}
                Err(e) => warn!(container = %name, error = %e, "couldn't remove the container that didn't start"),
            }
            *self.shared_net.lock().await = None;
            if self.shared_network().await?.is_none() {
                return Err(system(format!("{what}: {e}")));
            }
        };
        Ok(Main { user: image_user, node: node_volume, output, input })
    }

    /// Create container `name`, the agent copied in, attached, started; or
    /// what failed, and the engine's error.
    async fn create_and_start(
        &self,
        name: &str,
        options: CreateContainerOptions,
        body: ContainerCreateBody,
    ) -> Result<AttachContainerResults, (&'static str, bollard::errors::Error)> {
        self.docker.create_container(Some(options), body).await.map_err(|e| ("creating the job's container", e))?;
        let upload = UploadToContainerOptions { path: "/".into(), ..Default::default() };
        self.docker
            .upload_to_container(name, Some(upload), bollard::body_full(self.agent_tar.clone()))
            .await
            .map_err(|e| ("copying the step agent into the job's container", e))?;
        let attach = AttachContainerOptions { stream: true, stdin: true, stdout: true, stderr: true, ..Default::default() };
        let streams = self.docker.attach_container(name, Some(attach)).await.map_err(|e| ("attaching to the job's container", e))?;
        self.docker.start_container(name, None::<StartContainerOptions>).await.map_err(|e| ("starting the job's container", e))?;
        Ok(streams)
    }

    /// The tar `pack` writes, unpacked at `path` of container `name`
    /// through the engine's archive API.
    async fn upload_tar(
        &self,
        name: &str,
        path: &str,
        pack: impl FnOnce(tokio::sync::mpsc::Sender<bytes::Bytes>) -> tokio::task::JoinHandle<std::io::Result<()>>,
    ) -> Result<(), String> {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let packing = pack(tx);
        let body = futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|chunk| (chunk, rx)) });
        let options = UploadToContainerOptions { path: path.into(), ..Default::default() };
        let sent = self.docker.upload_to_container(name, Some(options), bollard::body_stream(body)).await;
        // a copy cut short says why: the packing's error, else the engine's
        let packed = packing.await.map_err(|e| e.to_string())?;
        packed.map_err(|e| format!("packing it: {e}"))?;
        sent.map_err(|e| format!("copying it: {e}"))
    }

    async fn run_agent(
        &self,
        job: &Job,
        at: &JobPlace,
        log: &Log,
        cancel: &mut Cancel,
        main: Main,
        seeded: bool,
    ) -> Result<JobResult, Failure> {
        let name = format!("{}-main", at.prefix);
        let Main { user: image_user, node: node_volume, output, input } = main;
        let start = AgentJob {
            user: image_user,
            node: node_volume
                .and(self.node.as_ref())
                .map(|n| agent::AgentNode { dir: agent::NODE_PATH.into(), version: n.version.clone() }),
            github_dir: at.github.as_ref().map(|_| agent::GITHUB_DIR.into()),
            checkout_helper: true,
            ..agent_job(job, agent::WORKSPACE.into(), seeded)
        };
        let output: AgentOutput = Box::pin(output.filter_map(|chunk| async move {
            match chunk {
                Ok(LogOutput::StdOut { message }) => Some(Ok(AgentOut::Stdout(message))),
                Ok(LogOutput::StdErr { message }) => Some(Ok(AgentOut::Stderr(message))),
                Ok(_) => None,
                Err(e) => Some(Err(e.to_string())),
            }
        }));
        let mut place = DockerPlace { inner: self, job, at, name, running: None, actions: 0 };
        self.shared.run(job, start, output, input, &mut place, log, cancel).await
    }

    /// What a Docker action's container is made of, as the agent asked: a
    /// `uses: docker://` image (at the digest the pipeline pinned, or as
    /// written and then pinned for the job), counted and from an allowed
    /// source; an action's own `docker://` image; or the Dockerfile of an
    /// action the job fetched, or of the workspace. Err: why not.
    fn want(
        &self,
        job: &Job,
        image: &ContainerImage,
        pulls: &mut crate::functions::JobPulls,
        state: &SharedActions,
        n: usize,
    ) -> Result<Want, String> {
        let pull = |image: &str, digest: Option<&str>, reference: String| {
            let at = match digest {
                Some(d) => Some(pinned(image, d)),
                None => lock(state).pins.get(&reference).cloned(),
            };
            let credentials = crate::functions::credentials_for(&job.registry_credentials, image);
            let report = at.is_none().then_some(reference);
            Want::Pull { image: Image { credentials, ..Image::new(at.unwrap_or_else(|| image.to_owned())) }, report }
        };
        match image {
            ContainerImage::Pull { image, digest } => {
                let reference = format!("docker://{image}");
                let source = forgust_oci::ImageRef::parse(image).map_err(|e| format!("{reference}: {e}"))?.canonical();
                if let Some(why) = refused(job, pulls, &reference, Some(&source), "image") {
                    return Err(why);
                }
                Ok(pull(image, digest.as_deref(), reference))
            }
            // the action's choice, as its Dockerfile's `FROM` would be
            ContainerImage::Image { image } => {
                let reference = format!("docker://{image}");
                forgust_oci::ImageRef::parse(image).map_err(|e| format!("{reference}: {e}"))?;
                Ok(pull(image, None, reference))
            }
            ContainerImage::Build { commit, dockerfile } => {
                if !lock(state).commits.contains(commit) {
                    return Err(format!("the job fetched no action at {commit}"));
                }
                let repo = self
                    .shared
                    .functions
                    .action_dir(commit)
                    .ok_or_else(|| format!("the action at {commit} is no longer on this runner"))?;
                // no link on the way: one of a repository's could lead out of
                // it, and send the runner host's files as the build's context
                let path = std::path::Path::new(dockerfile);
                if !crate::functions::inside(&repo, path) || !repo.join(path).is_file() {
                    return Err(format!("`{dockerfile}` isn't a file of the action"));
                }
                let (folder, file) = in_folder(dockerfile)?;
                use sha2::Digest as _;
                let hash = hex::encode(&sha2::Sha256::digest(dockerfile.as_bytes())[..8]);
                let tag = format!("forgust-action-{}:{commit}-{hash}", self.runner_id);
                Ok(Want::Build { commit: commit.clone(), context: repo.join(folder), dockerfile: file, tag })
            }
            // the runner's choice, not the job's: not counted against its allowed sources
            ContainerImage::Git => Ok(Want::Pull {
                image: Image::new(
                    self.cfg.git_image.clone().unwrap_or_else(|| format!("ghcr.io/forgust-dev/forgust-runner:{}", crate::VERSION)),
                ),
                report: None,
            }),
            ContainerImage::BuildLocal { dockerfile } => {
                if let Some(tag) = lock(state).local.get(dockerfile) {
                    return Ok(Want::Built(tag.clone()));
                }
                let (folder, file) = in_folder(dockerfile)?;
                let folder = if folder.is_empty() { agent::WORKSPACE.to_owned() } else { format!("{}/{folder}", agent::WORKSPACE) };
                let tag = format!("forgust-action-{}:job-{}-{n}", self.runner_id, job.id);
                self.local_images.lock().unwrap_or_else(|e| e.into_inner()).insert(job.id.to_string());
                Ok(Want::BuildLocal { key: dockerfile.clone(), folder, dockerfile: file, tag })
            }
        }
    }

    /// A Docker action's container: its image pulled or built (`want`, or
    /// why not), run beside the job's container (its network, its limits,
    /// the workspace and the `/github` volume), its output relayed, then
    /// removed. The agent hears its exit code, or nothing when it didn't
    /// run (why it says). Stopped (`state`'s receiver), it doesn't start,
    /// or its build stops, or it gets SIGTERM, then SIGKILL.
    #[expect(clippy::too_many_arguments)]
    fn action_container(
        &self,
        job: &Job,
        at: &JobPlace,
        name: String,
        run: ContainerRun,
        want: Result<Want, String>,
        (state, mut stopped): (SharedActions, tokio::sync::watch::Receiver<bool>),
        to_agent: tokio::sync::mpsc::Sender<ToStdin>,
        log: Log,
    ) -> tokio::task::JoinHandle<()> {
        let mut mounts = vec![volume_mount(&at.workspace, agent::CONTAINER_WORKSPACE, false)];
        mounts.extend(at.github.as_deref().map(|g| volume_mount(g, agent::CONTAINER_GITHUB, false)));
        let id = run.id;
        let checkout = run.image == ContainerImage::Git;
        let mut body = ContainerCreateBody {
            entrypoint: run.entrypoint.map(|e| vec![e]),
            // none: the image's own command
            cmd: (!run.args.is_empty()).then_some(run.args),
            env: Some(run.env.iter().map(|(k, v)| format!("{k}={v}")).collect()),
            working_dir: Some(agent::CONTAINER_WORKSPACE.into()),
            labels: Some(self.labels(job)),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            tty: Some(false),
            host_config: Some(self.host(&at.network, mounts)),
            ..Default::default()
        };
        let (docker, images) = (self.docker.clone(), self.images.clone());
        // what the runner says in the step goes through the agent, which masks it
        let say = Say { to_agent: to_agent.clone(), id };
        let builder = matches!(want, Ok(Want::Build { .. } | Want::BuildLocal { .. })).then(|| Builder {
            docker: self.docker.clone(),
            functions: self.shared.functions.clone(),
            runner_id: self.runner_id,
            network: at.network.clone(),
            kept_network: self.cfg.network_mode.clone(),
            job_labels: self.labels(job),
            main: format!("{}-main", at.prefix),
            nano_cpus: self.nano_cpus,
            memory: self.memory,
            say: say.clone(),
        });
        tokio::spawn(async move {
            // Err(None): stopped before it started
            let ran: Result<Option<i32>, Option<String>> = async {
                let image = match want? {
                    Want::Pull { image, report } => {
                        let local =
                            unless_stopped(&mut stopped, images.pull(&image, &log)).await.ok_or(None)?.map_err(|f| match checkout {
                                true => format!("set `[docker] git_image` to one the runner can pull: {}", f.message),
                                false => f.message,
                            })?;
                        if let Some(reference) = report
                            && let Some(digest) = repo_digest(&docker, &with_tag(&image.name), &local.id).await
                        {
                            lock(&state).pins.insert(reference.clone(), pinned(&image.name, &digest));
                            log.pinned(&reference, &digest);
                        }
                        local.id
                    }
                    Want::Built(tag) => tag,
                    Want::Build { commit, context, dockerfile, tag } => {
                        let builder = builder.as_ref().ok_or(None)?;
                        builder.build_kept(&commit, context, &dockerfile, &tag, &mut stopped).await?;
                        tag
                    }
                    Want::BuildLocal { key, folder, dockerfile, tag } => {
                        let builder = builder.as_ref().ok_or(None)?;
                        builder.build_local(&folder, &dockerfile, &tag, &mut stopped).await?;
                        lock(&state).local.insert(key, tag.clone());
                        tag
                    }
                };
                body.image = Some(image);
                let options = CreateContainerOptions { name: Some(name.clone()), ..Default::default() };
                docker.create_container(Some(options), body).await.map_err(|e| format!("creating its container: {e}"))?;
                let attach = AttachContainerOptions { stream: true, stdout: true, stderr: true, ..Default::default() };
                let mut output =
                    docker.attach_container(&name, Some(attach)).await.map_err(|e| format!("attaching to its container: {e}"))?.output;
                if *stopped.borrow() {
                    return Err(None);
                }
                docker.start_container(&name, None::<StartContainerOptions>).await.map_err(|e| format!("starting its container: {e}"))?;
                let (mut relaying, mut stopping) = (true, false);
                loop {
                    tokio::select! {
                        chunk = output.next() => match chunk {
                            Some(Ok(LogOutput::StdOut { message } | LogOutput::StdErr { message } | LogOutput::Console { message })) => {
                                // the agent is gone: the container still ends, or is stopped with the job
                                if relaying {
                                    relaying = to_agent.send(ToStdin::Output(id, message)).await.is_ok();
                                }
                            }
                            Some(Ok(_)) => {}
                            Some(Err(_)) | None => break,
                        },
                        () = stop_asked(&mut stopped), if !stopping => {
                            stopping = true;
                            let (docker, name) = (docker.clone(), name.clone());
                            tokio::spawn(async move {
                                let options = StopContainerOptions { t: Some(STOP_GRACE), signal: None };
                                if let Err(e) = docker.stop_container(&name, Some(options)).await {
                                    debug!(container = %name, error = %e, "stopping a Docker action");
                                }
                            });
                        }
                    }
                }
                let ended = docker.wait_container(&name, None::<WaitContainerOptions>).next().await;
                Ok(match ended {
                    Some(Ok(r)) => i32::try_from(r.status_code).ok(),
                    Some(Err(bollard::errors::Error::DockerContainerWaitError { code, .. })) => i32::try_from(code).ok(),
                    _ => None,
                })
            }
            .await;
            let _ = docker.remove_container(&name, Some(RemoveContainerOptions { force: true, v: true, ..Default::default() })).await;
            let exit_code = match ran {
                Ok(code) => code,
                Err(why) => {
                    if let Some(why) = why {
                        let what =
                            if checkout { "The checkout can't run in the runner's git image" } else { "The Docker action can't run" };
                        say.line(&format!("\x1b[31;1m{what}: {why}\x1b[0m")).await;
                    }
                    None
                }
            };
            let _ = to_agent.send(ToStdin::Line(ToAgent::ContainerEnded { id, exit_code })).await;
        })
    }

    /// Remove the images with `label`, but those `keep` keeps.
    async fn remove_images(&self, label: &str, keep: impl Fn(&bollard::models::ImageSummary) -> bool) {
        let images = self.docker.list_images(Some(ListImagesOptions { filters: Some(by_label(label)), ..Default::default() })).await;
        for i in images.unwrap_or_default().iter().filter(|i| !keep(i)) {
            if let Err(e) = self.docker.remove_image(&i.id, Some(RemoveImageOptions { force: true, ..Default::default() }), None).await {
                warn!(image = %i.id, error = %e, "couldn't remove an image");
            }
        }
    }

    /// Remove the images built of repositories' actions whose commit this
    /// runner no longer keeps (the cache's limits let it go).
    async fn remove_old_action_images(&self) {
        let label = format!("{LABEL_ACTION_RUNNER}={}", self.runner_id);
        self.remove_images(&label, |i| i.labels.get(LABEL_ACTION).is_some_and(|c| self.shared.functions.action_dir(c).is_some())).await;
    }

    /// A container of the job's: on its network, with its limits.
    fn host(&self, network: &str, mounts: Vec<Mount>) -> HostConfig {
        HostConfig {
            network_mode: Some(network.to_string()),
            mounts: Some(mounts),
            nano_cpus: self.nano_cpus,
            memory: self.memory,
            ..Default::default()
        }
    }

    /// The volume holding the runner's Node, filled if it isn't (ADR-0029
    /// amendment 9): None when the runner has none, or it couldn't be filled
    /// (said in the job's log; tried again ten minutes later): the job then
    /// runs without it, and only a JavaScript action fails.
    async fn node_volume(&self, image: &LocalImage, log: Option<&Log>) -> Option<String> {
        let node = self.node.as_ref()?;
        let volume = format!("forgust-node-{}-{}", self.runner_id, &node.digest[..16]);
        let mut state = self.node_state.lock().await;
        match *state {
            // the engine makes an empty one of a removed volume's name: not ours
            NodeState::Ready if self.holds_node(&volume, node).await => return Some(volume),
            NodeState::Failed(at) if at.elapsed() < NODE_RETRY => return None,
            _ => {}
        }
        match self.fill_node_volume(node, &volume, image).await {
            Ok(()) => {
                *state = NodeState::Ready;
                Some(volume)
            }
            Err(e) => {
                warn!(error = %e, "no Node for JavaScript actions");
                if let Some(log) = log {
                    log.line(&format!("\x1b[33;1mThe runner's Node for JavaScript actions couldn't be set up: {e}\x1b[0m"));
                }
                *state = NodeState::Failed(std::time::Instant::now());
                None
            }
        }
    }

    /// Whether `volume` is this runner's copy of `node`: its labels.
    async fn holds_node(&self, volume: &str, node: &NodeRuntime) -> bool {
        self.docker.inspect_volume(volume).await.is_ok_and(|v| {
            v.labels.get(LABEL_NODE) == Some(&node.digest) && v.labels.get(LABEL_NODE_RUNNER) == Some(&self.runner_id.to_string())
        })
    }

    /// Copy `node` into `volume`, unless it holds it whole already. Through a
    /// container of the job's image (pulled already) that never starts, the
    /// volume mounted without the image's files ([`node_mount`]): only the
    /// runner writes into it.
    async fn fill_node_volume(&self, node: &NodeRuntime, volume: &str, image: &LocalImage) -> Result<(), String> {
        if !self.holds_node(volume, node).await {
            // the engine's empty one, or a copy of other files: made again
            let _ = self.docker.remove_volume(volume, None::<RemoveVolumeOptions>).await;
            let labels =
                HashMap::from([(LABEL_NODE.to_string(), node.digest.clone()), (LABEL_NODE_RUNNER.to_string(), self.runner_id.to_string())]);
            let request = VolumeCreateRequest { name: Some(volume.to_owned()), labels: Some(labels), ..Default::default() };
            self.docker.create_volume(request).await.map_err(|e| format!("making its volume: {e}"))?;
            if !self.holds_node(volume, node).await {
                return Err(format!("a volume named {volume} is in the way (in use?)"));
            }
        }
        let filler = format!("forgust-node-fill-{}", self.runner_id);
        let remove = RemoveContainerOptions { force: true, ..Default::default() };
        let _ = self.docker.remove_container(&filler, Some(remove.clone())).await;
        let body = ContainerCreateBody {
            image: Some(image.id.clone()),
            // never started: something to name, whatever the image runs
            entrypoint: Some(vec![format!("{}/none", agent::NODE_PATH)]),
            cmd: Some(vec![]),
            // the runner's: a leftover goes with the start-up sweep
            labels: Some(HashMap::from([(LABEL_RUNNER.to_string(), self.runner_id.to_string())])),
            host_config: Some(HostConfig {
                network_mode: Some("none".into()),
                mounts: Some(vec![node_mount(volume, false)]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let options = image.container(&filler);
        self.docker.create_container(Some(options), body).await.map_err(|e| format!("filling its volume: {e}"))?;
        let filled = async {
            if self.node_marker_in(&filler).await.as_deref() == Some(node.digest.as_str()) {
                return Ok(());
            }
            info!(version = %node.version, %volume, "copying Node for JavaScript actions");
            // a copy cut short has no marker: the next job tries again
            self.upload_tar(&filler, agent::NODE_PATH, |tx| node.archive(tx)).await
        }
        .await;
        let _ = self.docker.remove_container(&filler, Some(remove)).await;
        filled
    }

    /// What a container's Node volume says it holds (its marker), when whole.
    async fn node_marker_in(&self, container: &str) -> Option<String> {
        let path = format!("{}/{}", agent::NODE_PATH, crate::node::MARKER);
        let options = DownloadFromContainerOptions { path };
        let mut tar = Vec::new();
        let mut s = self.docker.download_from_container(container, Some(options));
        while let Some(chunk) = s.next().await {
            tar.extend_from_slice(&chunk.ok()?);
            if tar.len() > 64 * 1024 {
                return None;
            }
        }
        let mut archive = tar::Archive::new(tar.as_slice());
        let mut entry = archive.entries().ok()?.next()?.ok()?;
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text).ok()?;
        Some(text.trim().to_owned())
    }

    /// This runner's Node volumes of other files (it was upgraded, or its
    /// `node_dir` changed), or all of them when it has none: removed when
    /// nothing uses them any more.
    async fn remove_old_node_volumes(&self) {
        let mine = format!("{LABEL_NODE_RUNNER}={}", self.runner_id);
        let volumes = self.volumes(&mine).await;
        let current = self.node.as_ref().map(|n| n.digest.as_str());
        for v in volumes {
            if v.labels.get(LABEL_NODE).map(String::as_str) != current {
                let _ = self.docker.remove_volume(&v.name, None::<RemoveVolumeOptions>).await;
            }
        }
    }

    /// Remove the containers, networks and volumes with this label.
    async fn remove_labelled(&self, label: &str) {
        self.remove_containers(label).await;
        self.remove_networks_and_volumes(label).await;
    }

    /// Remove the containers with this label, at once: they're stopped, and
    /// what they used is free, when this returns.
    async fn remove_containers(&self, label: &str) {
        let options = ListContainersOptions { all: true, filters: Some(by_label(label)), ..Default::default() };
        let containers = self.docker.list_containers(Some(options)).await.unwrap_or_default();
        let remove = containers.into_iter().filter_map(|c| c.id).map(|id| async move {
            let options = RemoveContainerOptions { force: true, v: true, ..Default::default() };
            if let Err(e) = self.docker.remove_container(&id, Some(options)).await {
                warn!(container = %id, error = %e, "couldn't remove a job's container");
            }
        });
        futures::future::join_all(remove).await;
    }

    /// The volumes with this label.
    async fn volumes(&self, label: &str) -> Vec<bollard::models::Volume> {
        let options = ListVolumesOptions { filters: Some(by_label(label)) };
        self.docker.list_volumes(Some(options)).await.ok().and_then(|v| v.volumes).unwrap_or_default()
    }

    /// Remove the networks and volumes with this label, at once: no
    /// container uses them any more.
    async fn remove_networks_and_volumes(&self, label: &str) {
        let networks = async {
            let options = ListNetworksOptions { filters: Some(by_label(label)) };
            let networks = self.docker.list_networks(Some(options)).await.unwrap_or_default();
            let remove = networks.into_iter().filter_map(|n| n.id).map(|id| async move {
                if let Err(e) = self.docker.remove_network(&id).await {
                    warn!(network = %id, error = %e, "couldn't remove a job's network");
                }
            });
            futures::future::join_all(remove).await;
        };
        let volumes = async {
            let remove = self.volumes(label).await.into_iter().map(|v| async move {
                if let Err(e) = self.docker.remove_volume(&v.name, Some(RemoveVolumeOptions { force: true })).await {
                    warn!(volume = %v.name, error = %e, "couldn't remove a job's volume");
                }
            });
            futures::future::join_all(remove).await;
        };
        futures::join!(networks, volumes);
    }
}

/// The engine's filter for what has this label.
fn by_label(label: &str) -> HashMap<String, Vec<String>> {
    HashMap::from([("label".to_string(), vec![label.to_string()])])
}

/// The first wait between two checks of a starting service.
const HEALTH_FIRST_WAIT: Duration = Duration::from_millis(100);

/// When to check a starting service again: soon at first, then less and less
/// often, up to its `interval`, so a job goes on as its service is ready
/// rather than at the next interval. A failure counts against `retries` only
/// when its check began an `interval` after the last that did, as if checked no
/// more often: the quick checks leave a slow service, even one whose checks
/// hang until their `timeout`, all the time it's given.
struct HealthWait {
    interval: Duration,
    start_period: Duration,
    next: Duration,
    /// When the last failure that counts was, since the start.
    counted: Option<Duration>,
    failures: u32,
}

impl HealthWait {
    fn new(h: &HealthCheck) -> Self {
        let interval = Duration::from_millis(h.interval_ms).max(HEALTH_FIRST_WAIT);
        Self { interval, start_period: Duration::from_millis(h.start_period_ms), next: HEALTH_FIRST_WAIT, counted: None, failures: 0 }
    }

    /// A check begun `from` after the start failed `at` after it: how long
    /// until the next one.
    fn failed(&mut self, from: Duration, at: Duration) -> Duration {
        if at >= self.start_period && self.counted.is_none_or(|c| from >= c + self.interval) {
            self.counted = Some(at);
            self.failures += 1;
        }
        let wait = self.next;
        self.next = (wait * 3 / 2).min(self.interval);
        wait
    }
}

/// An image as the engine has it, pulled for a job. Containers are made of
/// its id: another job may move its tag (to another platform's build) meanwhile.
struct LocalImage {
    id: String,
    /// Set when the job asked for one.
    platform: Option<String>,
    /// Its user, as its config says.
    user: Option<String>,
}

impl LocalImage {
    /// To make the container `name` of it.
    fn container(&self, name: &str) -> CreateContainerOptions {
        CreateContainerOptions { name: Some(name.to_owned()), platform: self.platform.clone().unwrap_or_default() }
    }
}

/// `linux/arm/v7`: its os, architecture and variant.
fn platform_parts(platform: &str) -> (&str, &str, Option<&str>) {
    let mut parts = platform.splitn(3, '/');
    (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next())
}

/// To inspect the build of an image for `platform`, on engines that hold several under a tag.
fn inspect_options(platform: Option<&str>) -> InspectImageOptions {
    let platform = platform.map(|p| {
        let (os, architecture, variant) = platform_parts(p);
        let mut p = serde_json::json!({ "os": os, "architecture": architecture });
        if let Some(v) = variant {
            p["variant"] = v.into();
        }
        p.to_string()
    });
    InspectImageOptions { platform, ..Default::default() }
}

/// Whether an image is a build for `arch` (and `variant`), as far as it says.
fn built_for(image: &bollard::models::ImageInspect, arch: &str, variant: Option<&str>) -> bool {
    let says = |s: &Option<String>, want: &str| s.as_deref().is_none_or(|s| s.is_empty() || want.is_empty() || s == want);
    says(&image.architecture, arch) && says(&image.variant, variant.unwrap_or_default())
}

/// The policy a job's image is pulled by: the job's own when this runner's
/// (`pull_policy`) leaves the choice. `always` checks a private image's
/// credentials each time, and `never` keeps a runner off the registries:
/// neither is a job's to change.
fn policy_of(runner: PullPolicy, job: Option<PullPolicy>) -> Result<PullPolicy, String> {
    match job {
        Some(p) if p != runner && runner != PullPolicy::IfNotPresent => {
            Err(format!("the job's pull policy `{}` isn't allowed on this runner, whose own is `{}`", p.name(), runner.name()))
        }
        p => Ok(p.unwrap_or(runner)),
    }
}

/// The engine's images, as jobs ask for them.
struct Images {
    docker: Docker,
    /// The engine's, as images say theirs.
    arch: String,
    policy: PullPolicy,
    /// By name: held from its check to its id read, as a pull for another
    /// platform moves the tag.
    names: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<Settled>>>>,
}

/// The image under a name that isn't of the engine's architecture though it
/// was pulled for it (its registry has no other, or none has it), and since
/// when: not asked for again before [`SETTLED_FOR`].
type Settled = Option<(String, std::time::Instant)>;

const SETTLED_FOR: Duration = Duration::from_secs(600);

impl Images {
    fn new(docker: Docker, arch: String, policy: PullPolicy) -> Self {
        Self { docker, arch, policy, names: Default::default() }
    }

    fn name(&self, name: &str) -> Arc<tokio::sync::Mutex<Settled>> {
        let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        // those nobody uses, with nothing to remember
        names.retain(|_, n| Arc::strong_count(n) > 1 || n.try_lock().is_ok_and(|s| s.is_some()));
        names.entry(name.to_owned()).or_default().clone()
    }

    async fn inspect(&self, name: &str, platform: Option<&str>) -> Option<bollard::models::ImageInspect> {
        self.docker.inspect_image(name, Some(inspect_options(platform))).await.ok()
    }

    /// The image `name` that `found` describes.
    async fn local(&self, name: &str, platform: Option<&str>, found: Option<bollard::models::ImageInspect>) -> LocalImage {
        let (mut id, user) = found.map_or((None, None), |i| (i.id, i.config.and_then(|c| c.user)));
        // by its tag's id, whatever the platform: an engine that holds several
        // builds under a tag makes no container of one build's own id
        if platform.is_some() {
            id = self.inspect(name, None).await.and_then(|i| i.id);
        }
        LocalImage { id: id.unwrap_or_else(|| name.to_owned()), platform: platform.map(str::to_owned), user }
    }

    /// Pull `image` unless the pull policy says it's there already.
    async fn pull(&self, image: &Image, log: &Log) -> Result<LocalImage, Failure> {
        let name = with_tag(&image.name);
        let policy =
            policy_of(self.policy, image.pull_policy).map_err(|e| fail(FailureReason::ImagePullFailure, format!("image {name}: {e}")))?;
        let platform = image.platform.as_deref();
        let shown = platform.map_or_else(|| name.clone(), |p| format!("{name} ({p})"));
        let (_, arch, variant) = platform.map_or(("linux", self.arch.as_str(), None), platform_parts);
        let lock = self.name(&name);
        let mut settled = lock.lock().await;
        let found = self.inspect(&name, platform).await;
        let settled_on = |i: &bollard::models::ImageInspect| {
            platform.is_none() && settled.as_ref().is_some_and(|(id, at)| i.id.as_ref() == Some(id) && at.elapsed() < SETTLED_FOR)
        };
        // a tag may hold the build another job asked for
        let right = found.as_ref().is_some_and(|i| built_for(i, arch, variant) || settled_on(i));
        match policy {
            PullPolicy::IfNotPresent if right => {
                log.line(&format!("Using image {shown}"));
                return Ok(self.local(&name, platform, found).await);
            }
            PullPolicy::Never if right || (platform.is_none() && found.is_some()) => return Ok(self.local(&name, platform, found).await),
            PullPolicy::Never => {
                return Err(fail(
                    FailureReason::ImagePullFailure,
                    format!("image {shown} isn't on this runner, and its pull policy is `never`"),
                ));
            }
            _ => {}
        }
        log.line(&format!("Pulling image {shown}"));
        let credentials = image.credentials.as_ref().map(|c| DockerCredentials {
            username: Some(c.username.clone()),
            password: Some(c.password.clone()),
            serveraddress: Some(c.registry.clone()),
            ..Default::default()
        });
        let options =
            CreateImageOptions { from_image: Some(name.clone()), platform: platform.unwrap_or_default().to_owned(), ..Default::default() };
        let mut stream = self.docker.create_image(Some(options), None, credentials);
        let mut failed = None;
        while let Some(item) = stream.next().await {
            if let Err(e) = item {
                failed = Some(e);
                break;
            }
        }
        let now = match failed {
            None => self.inspect(&name, platform).await,
            // built here for another platform, on no registry: as good as before
            Some(_) if policy == PullPolicy::IfNotPresent && platform.is_none() && found.is_some() => {
                log.line(&format!("Using image {shown}, built for another platform than this runner's"));
                found
            }
            Some(e) => return Err(fail(FailureReason::ImagePullFailure, format!("pulling {shown}: {e}"))),
        };
        if platform.is_none() {
            let other = now.as_ref().filter(|i| !built_for(i, arch, variant)).and_then(|i| i.id.clone());
            *settled = other.map(|id| (id, std::time::Instant::now()));
        }
        Ok(self.local(&name, platform, now).await)
    }
}

/// What the runner says in a Docker action's step: through the agent, which
/// masks it, as that container's output.
#[derive(Clone)]
struct Say {
    to_agent: tokio::sync::mpsc::Sender<ToStdin>,
    id: u32,
}

impl Say {
    async fn text(&self, text: String) {
        let _ = self.to_agent.send(ToStdin::Output(self.id, text.into())).await;
    }

    async fn line(&self, line: &str) {
        self.text(format!("{line}\n")).await;
    }
}

/// What builds a Docker action's image, in its container's task.
struct Builder {
    docker: Docker,
    functions: Arc<Functions>,
    runner_id: i64,
    /// The job's: a local action's build reaches what the job's steps reach.
    network: String,
    /// A kept image's: the runner's `network_mode`, or the engine's default.
    /// Never a job's, whose services could answer the build of an image
    /// other jobs use.
    kept_network: Option<String>,
    job_labels: HashMap<String, String>,
    /// The job's container, whose workspace a local action is in.
    main: String,
    nano_cpus: Option<i64>,
    memory: Option<i64>,
    say: Say,
}

impl Builder {
    /// The image of a repository's action at `commit`, built from the
    /// runner's copy (`context`) unless this runner has it already. Another
    /// job building it meanwhile is waited for.
    async fn build_kept(
        &self,
        commit: &str,
        context: PathBuf,
        dockerfile: &str,
        tag: &str,
        stopped: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), Option<String>> {
        let _building = unless_stopped(stopped, self.functions.pulling(&format!("build:{tag}"))).await.ok_or(None)?;
        let image = self.docker.inspect_image(tag, None::<InspectImageOptions>).await.ok();
        let labels = image.and_then(|i| i.config).and_then(|c| c.labels).unwrap_or_default();
        if labels.get(LABEL_ACTION_RUNNER) == Some(&self.runner_id.to_string()) {
            self.say.line(&format!("Using the action's image {tag}")).await;
            return Ok(());
        }
        // the context's own rules, not through a link
        let ignore = match crate::functions::inside(&context, std::path::Path::new(".dockerignore")) {
            true => std::fs::File::open(context.join(".dockerignore")).and_then(context::Ignore::read).unwrap_or_default(),
            false => context::Ignore::default(),
        };
        let (tx, rx) = tokio::sync::mpsc::channel::<bytes::Bytes>(4);
        let packing = Functions::send(context, tx);
        let tar = Box::pin(futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (Ok(b), rx)) }));
        let (tar, filtering) = context::filtered(tar, ignore, dockerfile.to_owned());
        let labels =
            HashMap::from([(LABEL_ACTION.to_string(), commit.to_string()), (LABEL_ACTION_RUNNER.to_string(), self.runner_id.to_string())]);
        let built = self.build(tag, labels, self.kept_network.clone(), dockerfile, tar, stopped).await;
        let sent = matches!(packing.await, Ok(Ok(()))) && matches!(filtering.await, Ok(Ok(())));
        built.and_then(|()| if sent { Ok(()) } else { Err(Some("sending the action's files to the build failed".into())) })
    }

    /// The image of a local action, built from `folder` of the job's
    /// container, for the job: removed with it.
    async fn build_local(
        &self,
        folder: &str,
        dockerfile: &str,
        tag: &str,
        stopped: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), Option<String>> {
        let ignore = self.ignore_in(folder).await;
        // `/.`: the folder's contents, at the tar's root
        let options = DownloadFromContainerOptions { path: format!("{folder}/.") };
        let tar = Box::pin(self.docker.download_from_container(&self.main, Some(options)).map(|r| r.map_err(std::io::Error::other)));
        let (tar, filtering) = context::filtered(tar, ignore, dockerfile.to_owned());
        let built = self.build(tag, self.job_labels.clone(), Some(self.network.clone()), dockerfile, tar, stopped).await;
        let read = matches!(filtering.await, Ok(Ok(())));
        built.and_then(|()| if read { Ok(()) } else { Err(Some("reading the action's folder failed".into())) })
    }

    /// The `.dockerignore` of `folder` in the job's container, if it has one.
    async fn ignore_in(&self, folder: &str) -> context::Ignore {
        let options = DownloadFromContainerOptions { path: format!("{folder}/.dockerignore") };
        let mut tar = Vec::new();
        let mut stream = self.docker.download_from_container(&self.main, Some(options));
        while let Some(Ok(piece)) = stream.next().await {
            tar.extend_from_slice(&piece);
            if tar.len() > 2 << 20 {
                break;
            }
        }
        let mut archive = tar::Archive::new(tar.as_slice());
        let file = archive.entries().ok().and_then(|mut e| e.next()).and_then(Result::ok).filter(|e| e.header().entry_type().is_file());
        file.and_then(|f| context::Ignore::read(f).ok()).unwrap_or_default()
    }

    /// Build `tag` from the context `tar` (on `network`, with the job's
    /// limits, no layer of an earlier build), its output to the step's log.
    /// A build that fails or is stopped leaves no layer behind.
    async fn build(
        &self,
        tag: &str,
        labels: HashMap<String, String>,
        network: Option<String>,
        dockerfile: &str,
        tar: impl futures::Stream<Item = std::io::Result<bytes::Bytes>> + Send + 'static,
        stopped: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), Option<String>> {
        self.say.line(&format!("Building the action's image {tag}")).await;
        let options = bollard::query_parameters::BuildImageOptions {
            dockerfile: dockerfile.to_owned(),
            t: Some(tag.to_owned()),
            rm: true,
            forcerm: true,
            // a layer built on a job's network may hold what its services answered
            nocache: true,
            networkmode: network,
            labels: Some(labels),
            memory: self.memory,
            cpuperiod: self.nano_cpus.map(|_| 100_000),
            cpuquota: self.nano_cpus.map(|n| n / 10_000),
            ..Default::default()
        };
        let mut stream = self.docker.build_image(options, None, Some(bollard::body_try_stream(tar)));
        // the last layer it made: what a failed build leaves goes
        let mut last: Option<String> = None;
        let failed = loop {
            tokio::select! {
                item = stream.next() => match item {
                    None => break None,
                    Some(Err(e)) => break Some(Some(format!("building its image: {e}"))),
                    Some(Ok(info)) => {
                        if let Some(e) = info.error_detail.and_then(|d| d.message) {
                            break Some(Some(format!("building its image: {e}")));
                        }
                        if let Some(text) = info.stream {
                            last = layer_of(&text).or(last);
                            self.say.text(text).await;
                        }
                    }
                },
                () = stop_asked(stopped) => break Some(None),
            }
        };
        let Some(why) = failed else { return Ok(()) };
        drop(stream);
        if let Some(id) = last {
            self.remove_dangling(&id).await;
        }
        Err(why)
    }

    /// Remove image `id` and its parents, if no tag names it (a layer of a
    /// build, not the image it started `FROM`).
    async fn remove_dangling(&self, id: &str) {
        let Ok(i) = self.docker.inspect_image(id, None::<InspectImageOptions>).await else { return };
        if i.repo_tags.is_none_or(|t| t.is_empty())
            && let Err(e) = self.docker.remove_image(id, None::<RemoveImageOptions>, None).await
        {
            debug!(image = %id, error = %e, "couldn't remove a failed build's layer");
        }
    }
}

/// The layer a build's output line names, as Docker (` ---> 1a2b…`) and
/// Podman (`--> 1a2b…`) print it.
fn layer_of(text: &str) -> Option<String> {
    text.lines().rev().find_map(|l| {
        let id = l.trim().strip_prefix("--->").or_else(|| l.trim().strip_prefix("-->"))?.split_whitespace().next()?;
        (id.len() >= 12 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_owned())
    })
}

/// A Dockerfile's path in its folder: (the folder, the file's name), or why
/// it isn't one.
fn in_folder(dockerfile: &str) -> Result<(String, String), String> {
    let p = std::path::Path::new(dockerfile);
    let normal = p.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir));
    let file = p.file_name().map(|f| f.to_string_lossy().into_owned());
    match (normal, file) {
        (true, Some(file)) => Ok((p.parent().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(), file)),
        _ => Err(format!("`{dockerfile}` isn't a path in the action's folder")),
    }
}

/// `work`, unless the container is stopped first: None then.
async fn unless_stopped<T>(stopped: &mut tokio::sync::watch::Receiver<bool>, work: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        done = work => Some(done),
        () = stop_asked(stopped) => None,
    }
}

/// Once the container is to stop (or its job is gone).
async fn stop_asked(stopped: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = stopped.wait_for(|s| *s).await;
}

/// `image` at `digest`, as the engine pulls it.
fn pinned(image: &str, digest: &str) -> String {
    match forgust_oci::ImageRef::parse(image) {
        Ok(i) => format!("{}@{digest}", i.name()),
        Err(_) => format!("{image}@{digest}"),
    }
}

/// The digest the image `id` was pulled at as `name`, from the engine: its
/// repository's, None for an image no registry gave.
async fn repo_digest(docker: &Docker, name: &str, id: &str) -> Option<String> {
    let repo = forgust_oci::ImageRef::parse(name).ok()?.name();
    let digests = docker.inspect_image(id, None::<InspectImageOptions>).await.ok()?.repo_digests?;
    digests.iter().filter_map(|d| forgust_oci::ImageRef::parse(d).ok()).find(|d| d.name() == repo).and_then(|d| d.digest)
}

/// `alpine` → `alpine:latest`: without a tag the engine would pull every tag.
fn with_tag(image: &str) -> String {
    let last = image.rsplit('/').next().unwrap_or(image);
    if last.contains(':') || last.contains('@') { image.to_string() } else { format!("{image}:latest") }
}

/// Usable in a container name.
fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') { c } else { '-' }).collect()
}

/// Whether the engine says a container's network doesn't exist: Docker 28 only
/// does at the container's start. The message may give the network's id, so
/// its name isn't looked for.
fn network_missing(e: &bollard::errors::Error) -> bool {
    matches!(e, bollard::errors::Error::DockerResponseServerError { status_code: 404, message }
        if message.contains("network ") && message.contains("not found"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_network_is_told_from_other_errors() {
        let missing = |status_code, message: &str| {
            network_missing(&bollard::errors::Error::DockerResponseServerError { status_code, message: message.into() })
        };
        let at_start = "failed to set up container networking: network forgust-runner-17-jobs not found";
        assert!(missing(404, at_start));
        assert!(missing(404, "network 1a2b3c4d5e6f not found"));
        assert!(!missing(500, at_start));
        assert!(!missing(404, "No such image: alpine:3"));
        assert!(!missing(404, "No such container: forgust-job-1"));
    }

    #[test]
    fn a_builds_layers_are_read_from_its_output() {
        assert_eq!(layer_of("Step 2/3 : COPY a /a\n ---> 1a2b3c4d5e6f\n").as_deref(), Some("1a2b3c4d5e6f"));
        assert_eq!(layer_of("--> 0123456789ab\n").as_deref(), Some("0123456789ab"));
        assert_eq!(layer_of(" ---> Running in 1a2b3c4d5e6f\n"), None);
        assert!(in_folder("../Dockerfile").is_err() && in_folder("/Dockerfile").is_err());
        assert_eq!(in_folder("docker/Dockerfile").unwrap(), ("docker".into(), "Dockerfile".into()));
    }

    #[test]
    fn a_job_may_choose_its_pull_policy_where_the_runner_leaves_it() {
        use PullPolicy::*;
        for p in [Always, IfNotPresent, Never] {
            assert_eq!(policy_of(IfNotPresent, Some(p)), Ok(p));
            assert_eq!(policy_of(p, None), Ok(p));
            assert_eq!(policy_of(p, Some(p)), Ok(p));
        }
        assert!(policy_of(Never, Some(Always)).unwrap_err().contains("`always` isn't allowed on this runner, whose own is `never`"));
        assert!(policy_of(Always, Some(IfNotPresent)).is_err() && policy_of(Always, Some(Never)).is_err());
    }

    #[test]
    fn an_image_is_known_by_its_platform() {
        let image = |arch: &str, variant: &str| bollard::models::ImageInspect {
            architecture: Some(arch.into()),
            variant: Some(variant.into()),
            ..Default::default()
        };
        assert!(built_for(&image("amd64", ""), "amd64", None));
        assert!(!built_for(&image("arm64", "v8"), "amd64", None));
        assert!(built_for(&image("arm64", "v8"), "arm64", None));
        assert!(!built_for(&image("arm", "v6"), "arm", Some("v7")));
        assert!(built_for(&Default::default(), "amd64", None), "it doesn't say");
        let v7 = inspect_options(Some("linux/arm/v7")).platform.unwrap();
        assert_eq!(v7, r#"{"architecture":"arm","os":"linux","variant":"v7"}"#);
        assert_eq!(inspect_options(None).platform, None);
    }

    #[test]
    fn pinned_images_lose_their_tag() {
        let d = format!("sha256:{}", "a".repeat(64));
        assert_eq!(pinned("alpine:3.22", &d), format!("docker.io/library/alpine@{d}"));
        assert_eq!(pinned("localhost:5000/a/b:1", &d), format!("localhost:5000/a/b@{d}"));
        assert_eq!(pinned(&format!("ghcr.io/a/b@{d}"), &d), format!("ghcr.io/a/b@{d}"));
    }

    #[test]
    fn a_starting_service_is_checked_often_and_given_as_long() {
        let ms = Duration::from_millis;
        let health = |interval_ms, start_period_ms, retries| HealthCheck {
            command: vec!["true".into()],
            interval_ms,
            timeout_ms: 5_000,
            retries,
            start_period_ms,
        };
        // when it's checked, each check taking `takes`, until it's given up on
        let checks_of = |h: &HealthCheck, takes: Duration| {
            let (mut w, mut at, mut all) = (HealthWait::new(h), Duration::ZERO, vec![]);
            loop {
                all.push(at);
                at += takes;
                let wait = w.failed(at - takes, at);
                assert!(wait <= w.interval, "{wait:?}");
                if w.failures > h.retries {
                    return all;
                }
                at += wait;
            }
        };
        let checks = |h: &HealthCheck| checks_of(h, ms(50));
        let h = health(2_000, 0, 30);
        let all = checks(&h);
        // ready after a second or so, as a database: seen within half of that
        for ready in [ms(300), ms(1_000), ms(2_500)] {
            let seen = *all.iter().find(|at| **at >= ready).unwrap();
            assert!(seen - ready <= ready / 2 + ms(50), "ready at {ready:?}, seen at {seen:?}");
        }
        // 31 failures an interval apart, as when it was checked only then
        assert!(*all.last().unwrap() >= ms(30 * 2_050), "{:?}", all.last());
        // nor sooner when each hangs until its timeout
        assert!(*checks_of(&health(5_000, 0, 3), ms(5_000)).last().unwrap() >= ms(3 * 10_000));
        // nothing counts before the start period
        assert!(*checks(&health(1_000, 20_000, 2)).last().unwrap() >= ms(20_000 + 2 * 1_050));
        // checked as often as asked when that's more often
        assert!(checks(&health(100, 0, 5)).windows(2).all(|w| w[1] - w[0] == ms(150)));
    }

    #[test]
    fn images_get_a_tag() {
        assert_eq!(with_tag("alpine"), "alpine:latest");
        assert_eq!(with_tag("alpine:3.20"), "alpine:3.20");
        assert_eq!(with_tag("localhost:5000/team/app"), "localhost:5000/team/app:latest");
        assert_eq!(with_tag("rust@sha256:abc"), "rust@sha256:abc");
        assert_eq!(sanitize("my db"), "my-db");
    }

    #[test]
    fn the_archive_api_tar_gives_its_file() {
        let mut b = tar::Builder::new(Vec::new());
        let body = vec![7u8; 600 * 1024];
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o600);
        h.set_cksum();
        b.append_data(&mut h, "transfer.tar", &body[..]).unwrap();
        let tar = b.into_inner().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        unwrap_one_file(&tar[..], &tx).unwrap();
        drop(tx);
        let mut got = Vec::new();
        while let Some(c) = rx.blocking_recv() {
            got.extend_from_slice(&c);
        }
        assert_eq!(got, body);

        let mut d = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Directory);
        h.set_size(0);
        h.set_cksum();
        d.append_data(&mut h, "out/", std::io::empty()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        assert!(unwrap_one_file(&d.into_inner().unwrap()[..], &tx).is_err());
    }
}
