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
//! Jobs without services on the shared network may start in a warm
//! container ([`crate::pool`]): made and started ahead, its agent waiting
//! for a job, labelled with the runner and a label of its own. A job takes
//! it (renamed as the job's), and removes it and its volumes by that label
//! when it ends. A job that
//! checks out gets its commit from the runner's git mirror
//! ([`crate::mirror`]) into the workspace before its agent starts.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use bollard::Docker;
use bollard::auth::DockerCredentials;
use bollard::container::LogOutput;
use bollard::models::{
    ContainerCreateBody, EndpointSettings, ExecConfig, HostConfig, Mount, MountType, NetworkCreateRequest, NetworkingConfig,
    VolumeCreateRequest,
};
use bollard::query_parameters::{
    AttachContainerOptions, CreateContainerOptions, CreateImageOptions, DownloadFromContainerOptions, InspectContainerOptions,
    KillContainerOptions, ListContainersOptions, ListImagesOptions, ListNetworksOptions, ListVolumesOptions, LogsOptions,
    RemoveContainerOptions, RemoveImageOptions, RemoveVolumeOptions, StartContainerOptions, StopContainerOptions, UploadToContainerOptions,
    WaitContainerOptions,
};
use forgust_runner_protocol::agent::{self, AgentFrame, AgentJob, ContainerImage, ContainerRun, Decoder, FetchKind, FromAgent, ToAgent};
use forgust_runner_protocol::job::{HealthCheck, Image, Job, Service, Step, StepKind, Transfer};
use forgust_runner_protocol::message::{ExecutorKind, FailureReason, Outcome, Phase};
use futures::StreamExt;
use tokio::io::AsyncWriteExt;
use tracing::{debug, info, warn};

use crate::config::{self, PullPolicy};
use crate::context;
use crate::executor::{Cancel, Executor, JobResult, Log};
use crate::functions::Functions;
use crate::mirror::{Mirrors, Seed};
use crate::node::NodeRuntime;
use crate::pool::Pool;
use crate::transfer::{JobRef, Outgoing, Transfers};
use forgust_runner_protocol::job::MAX_FUNCTIONS;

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
/// After a cancel, how long the agent has to run `when: always` steps.
const CANCEL_GRACE: Duration = Duration::from_secs(30);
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

struct Inner {
    docker: Docker,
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
    transfers: Arc<Transfers>,
    functions: Arc<Functions>,
    /// The Node for JavaScript actions, if the runner has one.
    node: Option<NodeRuntime>,
    /// Its volume, as far as this run of the runner knows.
    node_state: tokio::sync::Mutex<NodeState>,
    /// The jobs that built a local Docker action's image: removed with them.
    local_images: std::sync::Mutex<HashSet<String>>,
    /// How many actions the cache had let go when their images were last
    /// looked at.
    actions_swept: std::sync::atomic::AtomicU64,
    /// The projects' git mirrors, when the host has `git`.
    mirrors: Option<Arc<Mirrors>>,
    /// Warm containers, when jobs can have them (`warm_idle_secs`, the
    /// shared network).
    pool: Option<std::sync::Mutex<Pool<Warm>>>,
    /// Warm containers made so far: their names' end.
    warm_made: std::sync::atomic::AtomicU64,
    /// The jobs counted for an image's demand: the image, and the label of
    /// the warm container they took. Ended and removed with them.
    warm_jobs: std::sync::Mutex<HashMap<forgust_runner_protocol::job::JobId, (String, Option<String>)>>,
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
    /// this runner left behind.
    pub async fn connect(cfg: &config::Config) -> Result<Self> {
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
        let transfers = Arc::new(Transfers::new(cfg).context("preparing the cache directory")?);
        let functions = Arc::new(Functions::new(cfg).context("preparing the functions' directory")?);
        let node = NodeRuntime::find(cfg.node_dir.as_deref()).context("the Node for JavaScript actions")?;
        match &node {
            Some(n) => info!(version = %n.version, dir = %n.dir.display(), "Node for JavaScript actions"),
            None => warn!("no Node for JavaScript actions (`node_dir`): jobs that use one fail"),
        }
        let inner = Inner {
            docker,
            isolates: !podman,
            shared_net: Default::default(),
            cfg: d.clone(),
            runner_id: cfg.runner_id,
            agent_tar,
            nano_cpus,
            memory: d.memory_mb.map(|m| (m * 1024 * 1024) as i64),
            transfers,
            functions,
            node,
            node_state: Default::default(),
            local_images: Default::default(),
            actions_swept: Default::default(),
            mirrors: Mirrors::new(cfg).context("preparing the git mirrors' directory")?,
            pool: (d.warm_idle_secs > 0 && d.network_mode.is_none() && !podman)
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

/// What goes to the step agent's stdin, in order.
enum ToStdin {
    Line(ToAgent),
    /// A piece of a transfer's tar: a `Data` line, then the bytes.
    Data(bytes::Bytes),
    /// What a Docker action's container (by id) printed: an `Output` line, then the bytes.
    Output(u32, bytes::Bytes),
}

/// Write to the agent's stdin what comes on `rx`, until it closes (which
/// closes stdin) or the agent is gone.
async fn stdin_writer(mut input: impl tokio::io::AsyncWrite + Unpin, mut rx: tokio::sync::mpsc::Receiver<ToStdin>) {
    while let Some(m) = rx.recv().await {
        let (line, bytes) = match m {
            ToStdin::Line(l) => (l, None),
            ToStdin::Data(b) => (ToAgent::Data { len: b.len() }, Some(b)),
            ToStdin::Output(id, b) => (ToAgent::Output { id, len: b.len() }, Some(b)),
        };
        // the line and its bytes in one write
        let mut buf = serde_json::to_vec(&line).expect("messages serialize");
        buf.push(b'\n');
        buf.extend_from_slice(bytes.as_deref().unwrap_or_default());
        let sent = async {
            input.write_all(&buf).await?;
            input.flush().await
        }
        .await;
        if sent.is_err() {
            break;
        }
    }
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

/// Copy the agent's [`agent::OUT_FILE`] of `container` into `out`, through
/// the archive API (twenty times what the container's stdout moves): it
/// comes as a tar holding that one file.
async fn read_out_file(docker: &Docker, container: &str, out: &Outgoing) -> Result<()> {
    use bollard::query_parameters::DownloadFromContainerOptions;
    let stream = docker
        .download_from_container(container, Some(DownloadFromContainerOptions { path: agent::OUT_FILE.to_string() }))
        .map(|r| r.map_err(std::io::Error::other));
    let reader = tokio_util::io::SyncIoBridge::new(tokio_util::io::StreamReader::new(stream));
    let tx = out.sender();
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

    fn cache_usage(&self) -> Option<forgust_runner_protocol::message::CacheUsage> {
        Some(self.inner.transfers.usage())
    }

    fn shutdown(&self) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let inner = self.inner.clone();
        Box::pin(async move { inner.drain_warm().await })
    }

    fn run(&self, job: Job, log: Log, cancel: Cancel) -> Pin<Box<dyn Future<Output = JobResult> + Send>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let timeout = Duration::from_secs(job.timeout_secs.max(1));
            let label = format!("{LABEL_JOB}={}", job.id);
            let result = match tokio::time::timeout(timeout, inner.job(&job, &log, cancel)).await {
                Ok(Ok(r)) => r,
                Ok(Err(Failure { reason, message })) => {
                    log.line(&format!("\x1b[31;1mERROR: {message}\x1b[0m"));
                    JobResult::failed(reason, None)
                }
                Err(_) => {
                    log.line(&format!("\x1b[31;1mERROR: the job timed out after {}\x1b[0m", human(timeout)));
                    JobResult::failed(FailureReason::JobExecutionTimeout, None)
                }
            };
            // the result goes out now: removing a big workspace takes seconds,
            // and so does sending a shared cache; the slot stays taken until
            // both are done
            log.finished(result.clone());
            let warm = inner.warm_jobs.lock().unwrap_or_else(|e| e.into_inner()).remove(&job.id);
            let cleanup = async {
                inner.remove_labelled(&label).await;
                if let Some((_, Some(taken))) = &warm {
                    inner.remove_labelled(taken).await;
                }
                let built = inner.local_images.lock().unwrap_or_else(|e| e.into_inner()).remove(&job.id.to_string());
                if built {
                    inner.remove_images(&label, |_| false).await;
                }
                // what the cache let go of actions: their images go too
                let removed = inner.transfers.actions_removed();
                if inner.actions_swept.swap(removed, std::sync::atomic::Ordering::Relaxed) != removed {
                    inner.remove_old_action_images().await;
                }
            };
            futures::join!(cleanup, inner.transfers.late_uploads(job.id));
            if let (Some(pool), Some((image, _))) = (&inner.pool, &warm) {
                pool.lock().unwrap_or_else(|e| e.into_inner()).ended(image, std::time::Instant::now());
                inner.refill();
            }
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

/// What a job's Docker actions go by, shared with their containers' tasks.
#[derive(Default)]
struct JobActions {
    /// `docker://` references pulled as written, and the image they were
    /// pulled at: the same for the rest of the job.
    pins: HashMap<String, String>,
    /// The commits of the actions fetched for the job: the only ones built.
    commits: HashSet<String>,
    /// Local actions' Dockerfiles built for the job, and their images.
    local: HashMap<String, String>,
}

type SharedActions = Arc<std::sync::Mutex<JobActions>>;

fn lock(state: &SharedActions) -> std::sync::MutexGuard<'_, JobActions> {
    state.lock().unwrap_or_else(|e| e.into_inner())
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

/// A job that couldn't run, and why.
struct Failure {
    reason: FailureReason,
    message: String,
}

fn fail(reason: FailureReason, message: impl Into<String>) -> Failure {
    Failure { reason, message: message.into() }
}

fn system(e: impl std::fmt::Display) -> Failure {
    fail(FailureReason::RunnerSystemFailure, e.to_string())
}

impl Inner {
    fn labels(&self, job: &Job) -> HashMap<String, String> {
        HashMap::from([(LABEL_RUNNER.to_string(), self.runner_id.to_string()), (LABEL_JOB.to_string(), job.id.to_string())])
    }

    async fn job(self: &Arc<Self>, job: &Job, log: &Log, mut cancel: Cancel) -> Result<JobResult, Failure> {
        log.phase(Phase::Prepare);
        log.line(&format!("\x1b[1mRunning with forgust-runner {} (Docker executor)\x1b[0m", env!("CARGO_PKG_VERSION")));

        log.phase(Phase::ImagePull);
        // at once: the job waits for the slowest, not for the sum; the
        // mirror's fetch meanwhile
        let images = std::iter::once(&job.image).chain(job.services.iter().map(|s| &s.image));
        let pulls = futures::future::try_join_all(images.map(|i| pull(&self.docker, self.cfg.pull_policy, i, log)));
        let seeding = self.seed(job, log);
        let (pulled, seed) = tokio::select! {
            r = async { futures::join!(pulls, seeding) } => r,
            () = cancel.cancelled() => return Ok(JobResult::canceled()),
        };
        pulled?;

        let prefix = format!("forgust-job-{}", job.id);
        let name = format!("{prefix}-main");
        // what Docker actions see in `/github`: only an action step may run one
        let actions = job.steps.iter().any(|s| matches!(s.kind, StepKind::Action(_)));
        let shared = self.cfg.network_mode.is_none() && job.services.is_empty() && self.isolates;
        let warm = match shared {
            true => self.take_warm(job, &name).await,
            false => None,
        };
        let (at, main) = match warm {
            Some(w) => {
                log.phase(Phase::ContainerStart);
                log.line("Using a container started ahead for this image");
                let github = actions.then_some(w.github);
                (JobPlace { prefix, network: self.shared_network_name(), workspace: w.workspace, github }, w.main)
            }
            None => {
                // no service to reach by alias: the shared network spares creating and
                // removing one
                let shared = if shared { self.shared_network().await? } else { None };
                let (network, own_network) = match (&self.cfg.network_mode, shared) {
                    (Some(mode), _) => (mode.clone(), false),
                    (None, Some(name)) => (name, false),
                    (None, None) => {
                        let name = format!("{prefix}-net");
                        self.docker
                            .create_network(NetworkCreateRequest {
                                name: name.clone(),
                                labels: Some(self.labels(job)),
                                ..Default::default()
                            })
                            .await
                            .map_err(|e| system(format!("creating the job's network: {e}")))?;
                        (name, true)
                    }
                };
                let volume = format!("{prefix}-workspace");
                let github = actions.then(|| format!("{prefix}-github"));
                futures::future::try_join_all(std::iter::once(&volume).chain(&github).map(|v| async move {
                    self.docker
                        .create_volume(VolumeCreateRequest { name: Some(v.clone()), labels: Some(self.labels(job)), ..Default::default() })
                        .await
                        .map_err(|e| system(format!("creating the job's volume {v}: {e}")))
                }))
                .await?;

                if !job.services.is_empty() {
                    log.phase(Phase::Services);
                    futures::future::try_join_all(
                        job.services.iter().map(|s| self.start_service(job, s, &prefix, &network, own_network, log)),
                    )
                    .await?;
                    for s in &job.services {
                        if let Some(h) = &s.health {
                            tokio::select! {
                                r = self.wait_healthy(s, h, &prefix, log) => r?,
                                () = cancel.cancelled() => return Ok(JobResult::canceled()),
                            }
                        }
                    }
                }

                log.phase(Phase::ContainerStart);
                let main =
                    self.make_main(&name, &job.image.name, &network, &volume, github.as_deref(), self.labels(job), Some(log)).await?;
                (JobPlace { prefix, network, workspace: volume, github }, main)
            }
        };
        self.run_agent(job, &at, log, &mut cancel, main, seed).await
    }

    /// The commit of the job's first checkout, from the runner's mirror.
    async fn seed(&self, job: &Job, log: &Log) -> Option<Seed> {
        let mirrors = self.mirrors.as_ref()?;
        let c = job.steps.iter().find_map(|s| match &s.kind {
            StepKind::Checkout(c) => Some(c),
            _ => None,
        })?;
        mirrors.seed(c, &job.token, log).await
    }

    /// A warm container of the job's image (as pulled for it), renamed
    /// `name`, noted as the job's (it goes with the job, however that
    /// ends); the job counts for the image's demand either way. Those made
    /// of another build of its tag go.
    async fn take_warm(self: &Arc<Self>, job: &Job, name: &str) -> Option<Warm> {
        let pool = self.pool.as_ref()?;
        let image = with_tag(&job.image.name);
        let id = self.docker.inspect_image(&image, None::<bollard::query_parameters::InspectImageOptions>).await.ok().and_then(|i| i.id);
        let (taken, stale) =
            pool.lock().unwrap_or_else(|e| e.into_inner()).start(&image, std::time::Instant::now(), |w| id.as_ref() == Some(&w.image_id));
        let taken_label = taken.as_ref().map(|w| w.label.clone());
        self.warm_jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(job.id, (image, taken_label));
        if !stale.is_empty() {
            let inner = self.clone();
            tokio::spawn(async move { futures::future::join_all(stale.into_iter().map(|w| inner.remove_warm(w))).await });
        }
        // the next job of the image finds one too
        self.refill();
        let w = taken?;
        // its agent may be gone (the engine restarted): the job makes its own
        let renamed =
            self.docker.rename_container(&w.name, bollard::query_parameters::RenameContainerOptions { name: name.to_owned() }).await;
        if let Err(e) = &renamed {
            warn!(container = %w.name, error = %e, "a warm container can't be used");
        }
        if renamed.is_err() || !self.running(name).await {
            if let Some((_, label)) = self.warm_jobs.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&job.id) {
                *label = None;
            }
            self.remove_warm(w).await;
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
                let late = pool.lock().unwrap_or_else(|e| e.into_inner()).filled(&image, made);
                if let Some(w) = late {
                    inner.remove_warm(w).await;
                    pool.lock().unwrap_or_else(|e| e.into_inner()).filled(&image, None);
                }
            });
        }
    }

    /// A container of `image` (pulled already), on the shared network, with
    /// a workspace and a `/github` volume, started: its agent waits.
    async fn make_warm(&self, image: &str) -> Result<Warm, Failure> {
        let network = self.shared_network().await?.ok_or_else(|| system("no shared network"))?;
        let image_id = self
            .docker
            .inspect_image(image, None::<bollard::query_parameters::InspectImageOptions>)
            .await
            .ok()
            .and_then(|i| i.id)
            .ok_or_else(|| system(format!("{image} isn't on this runner")))?;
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
            self.make_main(&name, image, &network, &workspace, Some(&github), labels.clone(), None).await
        }
        .await;
        match made {
            Ok(main) => Ok(Warm { name, label, workspace, github, image_id, main }),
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

    async fn start_service(
        &self,
        job: &Job,
        s: &Service,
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
            image: Some(with_tag(&s.image.name)),
            env: Some(s.env.iter().map(|e| format!("{}={}", e.name, e.value)).collect()),
            cmd: s.command.clone(),
            entrypoint: s.image.entrypoint.clone(),
            labels: Some(self.labels(job)),
            host_config: Some(HostConfig { network_mode: Some(network.to_string()), ..Default::default() }),
            networking_config: networking,
            ..Default::default()
        };
        let options = CreateContainerOptions { name: Some(name.clone()), ..Default::default() };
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
        let start_period = Duration::from_millis(h.start_period_ms);
        let interval = Duration::from_millis(h.interval_ms.max(100));
        let timeout = Duration::from_millis(h.timeout_ms.max(100));
        let mut failures = 0u32;
        log.line(&format!("Waiting for service {} to be healthy", s.name));
        loop {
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
            if start.elapsed() >= start_period {
                failures += 1;
            }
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
            tokio::time::sleep(interval).await;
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
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Container `name` of `image` on `network`, with the workspace and
    /// `/github` volumes, the agent copied in, attached, started.
    #[allow(clippy::too_many_arguments)]
    async fn make_main(
        &self,
        name: &str,
        image: &str,
        network: &str,
        workspace: &str,
        github: Option<&str>,
        labels: HashMap<String, String>,
        log: Option<&Log>,
    ) -> Result<Main, Failure> {
        // the image's user runs the steps; the agent starts as root to hand it the workspace
        let image_user = self
            .docker
            .inspect_image(&with_tag(image), None::<bollard::query_parameters::InspectImageOptions>)
            .await
            .ok()
            .and_then(|i| i.config)
            .and_then(|c| c.user)
            .filter(|u| !u.is_empty() && !matches!(u.as_str(), "root" | "0" | "0:0" | "root:root"));
        let mut mounts = vec![Mount {
            target: Some(agent::WORKSPACE.to_string()),
            source: Some(workspace.to_string()),
            typ: Some(MountType::VOLUME),
            ..Default::default()
        }];
        mounts.extend(github.map(|g| volume_mount(g, agent::GITHUB_DIR, false)));
        let node_volume = self.node_volume(image, log).await;
        if let Some(node) = &node_volume {
            mounts.push(node_mount(node, true));
        }
        let body = ContainerCreateBody {
            user: image_user.as_ref().map(|_| "0:0".to_string()),
            image: Some(with_tag(image)),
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
        let options = CreateContainerOptions { name: Some(name.to_owned()), ..Default::default() };
        if let Err(e) = self.docker.create_container(Some(options.clone()), body.clone()).await {
            // the shared network was removed meanwhile (`docker network prune`): made again, once
            if !(network == self.shared_network_name() && e.to_string().contains("not found")) {
                return Err(system(format!("creating the job's container: {e}")));
            }
            *self.shared_net.lock().await = None;
            self.shared_network().await?;
            self.docker.create_container(Some(options), body).await.map_err(|e| system(format!("creating the job's container: {e}")))?;
        }
        self.docker
            .upload_to_container(
                name,
                Some(UploadToContainerOptions { path: "/".into(), ..Default::default() }),
                bollard::body_full(self.agent_tar.clone()),
            )
            .await
            .map_err(|e| system(format!("copying the step agent into the job's container: {e}")))?;
        let attach = AttachContainerOptions { stream: true, stdin: true, stdout: true, stderr: true, ..Default::default() };
        let bollard::container::AttachContainerResults { output, input } =
            self.docker.attach_container(name, Some(attach)).await.map_err(|e| system(format!("attaching to the job's container: {e}")))?;
        self.docker
            .start_container(name, None::<StartContainerOptions>)
            .await
            .map_err(|e| system(format!("starting the job's container: {e}")))?;
        Ok(Main { user: image_user, node: node_volume, output, input })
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
        seed: Option<Seed>,
    ) -> Result<JobResult, Failure> {
        let JobPlace { prefix, network: _, workspace: _, github } = at;
        let name = format!("{prefix}-main");
        let Main { user: image_user, node: node_volume, mut output, input } = main;
        let seeded = match seed {
            Some(s) => match self.upload_tar(&name, agent::WORKSPACE, |tx| s.send(tx)).await {
                Ok(()) => true,
                Err(e) => {
                    log.line(&format!("\x1b[33;1mThe runner's copy of the repository didn't go into the job: {e}\x1b[0m"));
                    false
                }
            },
            None => false,
        };

        let start = ToAgent::Start(Box::new(AgentJob {
            workspace: agent::WORKSPACE.into(),
            env: job.env.clone(),
            runtime_env: job.runtime_env.clone(),
            token: job.token.clone(),
            user: image_user,
            steps: job.steps.clone(),
            outputs: job.outputs.clone(),
            needs: job.needs.clone(),
            node: node_volume
                .and(self.node.as_ref())
                .map(|n| agent::AgentNode { dir: agent::NODE_PATH.into(), version: n.version.clone() }),
            github_dir: github.as_ref().map(|_| agent::GITHUB_DIR.into()),
            seeded,
        }));
        let (to_agent, stdin_rx) = tokio::sync::mpsc::channel::<ToStdin>(8);
        let writer = tokio::spawn(stdin_writer(input, stdin_rx));
        to_agent.send(ToStdin::Line(start)).await.map_err(|_| system("the step agent went away before its job"))?;

        let job_ref = JobRef { id: job.id, project_id: job.project.id, token: job.token.clone() };
        // an outgoing transfer: its step, and where its tar goes, opened when
        // the tar comes (data frames, or the agent's file once packed)
        let mut outgoing: Option<(Step, Option<Outgoing>)> = None;
        let mut transfers: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        let mut pulls = crate::functions::JobPulls::default();
        let mut decoder = Decoder::default();
        let mut canceled_at: Option<tokio::time::Instant> = None;
        let mut done: Option<FromAgent> = None;
        // the Docker action's container running, how many ran, and what they go by
        let mut running: Option<Running> = None;
        let mut actions = 0usize;
        let job_actions = SharedActions::default();
        loop {
            let grace_over = async {
                match canceled_at {
                    Some(at) => tokio::time::sleep_until(at + CANCEL_GRACE).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                chunk = output.next() => match chunk {
                    Some(Ok(LogOutput::StdOut { message })) => {
                        decoder.push(&message);
                        loop {
                            match decoder.next_frame() {
                                Ok(Some(AgentFrame::Log(bytes))) => log.write(bytes),
                                Ok(Some(AgentFrame::Event(FromAgent::StepStarted { id }))) => {
                                    let step = job.steps.iter().find(|s| s.id == id);
                                    log.phase(step.map_or(Phase::Step { id: id.clone() }, Phase::of_step));
                                    match step.and_then(|s| s.kind.transfer().map(|t| (s, t))) {
                                        Some((step, Transfer::In)) => {
                                            transfers.push(self.restore(&job_ref, step.clone(), to_agent.clone(), log.clone()));
                                        }
                                        Some((step, Transfer::Out)) => outgoing = Some((step.clone(), None)),
                                        None => {}
                                    }
                                }
                                Ok(Some(AgentFrame::Data(bytes))) => {
                                    // a writer that gave up says why when the tar is whole
                                    if let Some(out) = outgoing.as_mut().and_then(|(step, out)| self.spool(job, step, out)) {
                                        out.write(bytes.into()).await;
                                    }
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::Packed { id, files, bytes, in_file }))) => {
                                    let spooled = outgoing.take().filter(|(step, _)| step.id == id).and_then(|(step, mut out)| {
                                        self.spool(job, &step, &mut out)?;
                                        Some((step, out?))
                                    });
                                    match spooled {
                                        Some((step, out)) => {
                                            // the agent's file: read out of its container first
                                            let from = in_file.then(|| name.clone());
                                            transfers.push(self.save(&job_ref, step, out, from, files, bytes, to_agent.clone(), log.clone()));
                                        }
                                        // nothing to keep: the step fails (an artifact) or warns (a cache)
                                        _ => {
                                            let _ = to_agent.send(ToStdin::Line(ToAgent::TransferDone { ok: false, matched_key: None })).await;
                                        }
                                    }
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::Fetch { reference, digest, kind }))) => {
                                    let want = (reference, digest, kind);
                                    let fetched = job_actions.clone();
                                    transfers.push(self.fetch(job, &job_ref, &mut pulls, want, fetched, to_agent.clone(), log.clone()));
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::Container(run)))) => {
                                    if running.as_ref().is_some_and(|r| !r.task.0.is_finished()) {
                                        log.line("\x1b[31;1mA container still runs: a job runs one at a time\x1b[0m");
                                        let _ = to_agent.send(ToStdin::Line(ToAgent::ContainerEnded { id: run.id, exit_code: None })).await;
                                    } else {
                                        actions += 1;
                                        let name = format!("{prefix}-action-{actions}");
                                        let want = self.want(job, &run.image, &mut pulls, &job_actions, actions);
                                        let (stop, stopped) = tokio::sync::watch::channel(false);
                                        let id = run.id;
                                        let task = self.action_container(
                                            job,
                                            at,
                                            name,
                                            *run,
                                            want,
                                            (job_actions.clone(), stopped),
                                            to_agent.clone(),
                                            log.clone(),
                                        );
                                        running = Some(Running { id, task: AbortOnDrop(task), stop });
                                    }
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::StopContainer { id }))) => {
                                    // its task stops it, or doesn't start it
                                    if let Some(r) = running.as_ref().filter(|r| r.id == id) {
                                        let _ = r.stop.send(true);
                                    }
                                }
                                // a transfer the agent couldn't pack: what it sent is dropped
                                Ok(Some(AgentFrame::Event(FromAgent::StepEnded { .. }))) => outgoing = None,
                                Ok(Some(AgentFrame::Event(d @ FromAgent::Done { .. }))) => done = Some(d),
                                Ok(None) => break,
                                Err(e) => return Err(system(format!("the step agent sent something unreadable: {e}"))),
                            }
                        }
                    }
                    Some(Ok(LogOutput::StdErr { message })) => {
                        warn!(job = %job.id, "agent: {}", String::from_utf8_lossy(&message).trim_end());
                        log.write_stderr(message.to_vec());
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        debug!(job = %job.id, error = %e, "attach stream ended");
                        break;
                    }
                    None => break,
                },
                () = cancel.cancelled(), if canceled_at.is_none() => {
                    canceled_at = Some(tokio::time::Instant::now());
                    for t in &transfers {
                        t.abort();
                    }
                    // the agent may be gone already: the stream's end says so
                    let _ = to_agent.send(ToStdin::Line(ToAgent::Cancel)).await;
                }
                () = grace_over => {
                    log.line("\x1b[33;1mThe job didn't stop in time after its cancel: killed\x1b[0m");
                    let _ = self.docker.kill_container(&name, None::<KillContainerOptions>).await;
                    return Ok(JobResult::canceled());
                }
            }
            if done.is_some() {
                break;
            }
        }
        for t in &transfers {
            t.abort();
        }
        drop(to_agent);
        let _ = tokio::time::timeout(Duration::from_secs(5), writer).await;
        match done {
            Some(FromAgent::Done { outcome: Outcome::Success, outputs, .. }) => Ok(JobResult { outputs, ..JobResult::success() }),
            Some(FromAgent::Done { outcome: Outcome::Canceled, .. }) => Ok(JobResult::canceled()),
            Some(FromAgent::Done { outcome: Outcome::Failed, failure_reason, exit_code, outputs }) => {
                Ok(JobResult { outputs, ..JobResult::failed(failure_reason.unwrap_or(FailureReason::ScriptFailure), exit_code) })
            }
            _ => {
                // the container ended without the agent's word: say what we know
                let state = self.docker.inspect_container(&name, None::<InspectContainerOptions>).await.ok().and_then(|c| c.state);
                let oom = state.as_ref().and_then(|s| s.oom_killed).unwrap_or(false);
                let code = state.as_ref().and_then(|s| s.exit_code);
                if canceled_at.is_some() {
                    return Ok(JobResult::canceled());
                }
                if oom {
                    return Err(fail(FailureReason::ScriptFailure, "the job's container ran out of memory and was killed"));
                }
                Err(system(format!(
                    "the job's container stopped unexpectedly (exit code {})",
                    code.map_or("unknown".into(), |c| c.to_string())
                )))
            }
        }
    }

    /// An incoming transfer: its tar to the agent, then the verdict.
    fn restore(&self, job: &JobRef, step: Step, to_agent: tokio::sync::mpsc::Sender<ToStdin>, log: Log) -> tokio::task::JoinHandle<()> {
        let (transfers, job) = (self.transfers.clone(), job.clone());
        tokio::spawn(async move {
            let (tx, mut chunks) = tokio::sync::mpsc::channel::<bytes::Bytes>(4);
            let forward = {
                let to_agent = to_agent.clone();
                async move {
                    while let Some(c) = chunks.recv().await {
                        if to_agent.send(ToStdin::Data(c)).await.is_err() {
                            break;
                        }
                    }
                }
            };
            let ((ok, matched_key), ()) = tokio::join!(transfers.restore(&job, &step, tx, &log), forward);
            let _ = to_agent.send(ToStdin::Line(ToAgent::DataEnd)).await;
            let _ = to_agent.send(ToStdin::Line(ToAgent::TransferDone { ok, matched_key })).await;
        })
    }

    /// A function or action the agent asked for (reference, digest or
    /// commit, kind): its files, then the digest pulled (or none: why is in
    /// the log). A function the runner pinned itself is reported; an
    /// action's commit is kept in `fetched`.
    #[allow(clippy::too_many_arguments)]
    fn fetch(
        &self,
        job: &Job,
        job_ref: &JobRef,
        pulls: &mut crate::functions::JobPulls,
        (reference, digest, kind): (String, Option<String>, FetchKind),
        fetched: SharedActions,
        to_agent: tokio::sync::mpsc::Sender<ToStdin>,
        log: Log,
    ) -> tokio::task::JoinHandle<()> {
        let what = if kind == FetchKind::Git { "action" } else { "function" };
        // a git action's source the server checks, when it pins it
        let refused = refused(job, pulls, &reference, (kind == FetchKind::Oci).then_some(reference.as_str()), what);
        let functions = self.functions.clone();
        let transfers = self.transfers.clone();
        let job_ref = job_ref.clone();
        let credentials = job.registry_credentials.clone();
        tokio::spawn(async move {
            let sent: Result<String, String> = async {
                if let Some(why) = refused {
                    return Err(why);
                }
                let (pinned, dir, downloaded) = match kind {
                    FetchKind::Oci => {
                        let (pinned, dir, downloaded) = functions
                            .get(&reference, digest.as_deref(), &credentials, &log)
                            .await
                            .map_err(|e| format!("The function {reference} can't be pulled: {e:#}"))?;
                        if digest.is_none() {
                            log.pinned(&reference, &pinned);
                        }
                        (pinned, dir, downloaded)
                    }
                    // the server records the pin it makes: no `ActionPinned`
                    FetchKind::Git => {
                        let sha = match digest {
                            Some(sha) => sha,
                            None => transfers
                                .resolve_action(&job_ref, &reference)
                                .await
                                .map_err(|e| format!("The action {reference} can't be used: {e:#}"))?,
                        };
                        let (dir, downloaded) = functions
                            .get_action(&transfers, &job_ref, &reference, &sha, &log)
                            .await
                            .map_err(|e| format!("The action {reference} can't be fetched: {e:#}"))?;
                        lock(&fetched).commits.insert(sha.clone());
                        (sha, dir, downloaded)
                    }
                };
                // past the cache's size now, maybe: this one stays while it's sent
                if downloaded {
                    transfers.evict(Some(dir.clone())).await;
                }
                let (tx, mut pieces) = tokio::sync::mpsc::channel::<bytes::Bytes>(4);
                let packing = Functions::send(dir, tx);
                while let Some(p) = pieces.recv().await {
                    // the job is gone: packing stops with the channel
                    if to_agent.send(ToStdin::Data(p)).await.is_err() {
                        break;
                    }
                }
                let ok = matches!(packing.await, Ok(Ok(())));
                let _ = to_agent.send(ToStdin::Line(ToAgent::DataEnd)).await;
                ok.then_some(pinned).ok_or_else(|| format!("The {what} {reference} can't be sent to the job"))
            }
            .await;
            let digest = sent.map_err(|why| log.line(&format!("\x1b[31;1m{why}\x1b[0m"))).ok();
            let _ = to_agent.send(ToStdin::Line(ToAgent::Fetched { digest })).await;
        })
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
            Want::Pull { image: Image { name: at.unwrap_or_else(|| image.to_owned()), entrypoint: None, credentials }, report }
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
                let repo =
                    self.functions.action_dir(commit).ok_or_else(|| format!("the action at {commit} is no longer on this runner"))?;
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
    #[allow(clippy::too_many_arguments)]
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
        let (docker, policy) = (self.docker.clone(), self.cfg.pull_policy);
        // what the runner says in the step goes through the agent, which masks it
        let say = Say { to_agent: to_agent.clone(), id };
        let builder = matches!(want, Ok(Want::Build { .. } | Want::BuildLocal { .. })).then(|| Builder {
            docker: self.docker.clone(),
            functions: self.functions.clone(),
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
                        unless_stopped(&mut stopped, pull(&docker, policy, &image, &log)).await.ok_or(None)?.map_err(|f| f.message)?;
                        let name = with_tag(&image.name);
                        if let Some(reference) = report
                            && let Some(digest) = repo_digest(&docker, &name).await
                        {
                            lock(&state).pins.insert(reference.clone(), pinned(&image.name, &digest));
                            log.pinned(&reference, &digest);
                        }
                        name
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
                        say.line(&format!("\x1b[31;1mThe Docker action can't run: {why}\x1b[0m")).await;
                    }
                    None
                }
            };
            let _ = to_agent.send(ToStdin::Line(ToAgent::ContainerEnded { id, exit_code })).await;
        })
    }

    /// Remove the images with `label`, but those `keep` keeps.
    async fn remove_images(&self, label: &str, keep: impl Fn(&bollard::models::ImageSummary) -> bool) {
        let filters = HashMap::from([("label".to_string(), vec![label.to_string()])]);
        let images = self.docker.list_images(Some(ListImagesOptions { filters: Some(filters), ..Default::default() })).await;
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
        self.remove_images(&label, |i| i.labels.get(LABEL_ACTION).is_some_and(|c| self.functions.action_dir(c).is_some())).await;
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

    /// Open where an outgoing step's tar goes, once: None when it can't be
    /// (the step then ends with nothing kept, as a broken tar would).
    fn spool<'a>(&self, job: &Job, step: &Step, out: &'a mut Option<Outgoing>) -> Option<&'a Outgoing> {
        if out.is_none() {
            match self.transfers.outgoing(step) {
                Ok(o) => *out = Some(o),
                Err(e) => warn!(job = %job.id, error = %e, "no spool for a transfer"),
            }
        }
        out.as_ref()
    }

    /// An outgoing transfer's tar, kept or uploaded; then the verdict.
    /// `from`: the container whose [`agent::OUT_FILE`] holds the tar, else
    /// it came as data frames.
    #[allow(clippy::too_many_arguments)]
    fn save(
        &self,
        job: &JobRef,
        step: Step,
        out: Outgoing,
        from: Option<String>,
        files: u64,
        bytes: u64,
        to_agent: tokio::sync::mpsc::Sender<ToStdin>,
        log: Log,
    ) -> tokio::task::JoinHandle<()> {
        let (transfers, job, docker) = (self.transfers.clone(), job.clone(), self.docker.clone());
        tokio::spawn(async move {
            let read = match &from {
                None => Ok(()),
                Some(container) => read_out_file(&docker, container, &out).await,
            };
            let ok = match read {
                Ok(()) => transfers.save(&job, &step, out, files, bytes, &log).await,
                Err(e) => {
                    log.line(&format!("\x1b[31;1mThe step's files were not read out of the container: {e:#}\x1b[0m"));
                    drop(out);
                    // only artifacts fail the job, as a broken stream would
                    !matches!(step.kind, forgust_runner_protocol::job::StepKind::UploadArtifacts(_))
                }
            };
            let _ = to_agent.send(ToStdin::Line(ToAgent::TransferDone { ok, matched_key: None })).await;
        })
    }

    /// The volume holding the runner's Node, filled if it isn't (ADR-0029
    /// amendment 9): None when the runner has none, or it couldn't be filled
    /// (said in the job's log; tried again ten minutes later): the job then
    /// runs without it, and only a JavaScript action fails.
    async fn node_volume(&self, image: &str, log: Option<&Log>) -> Option<String> {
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
    async fn fill_node_volume(&self, node: &NodeRuntime, volume: &str, image: &str) -> Result<(), String> {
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
            image: Some(with_tag(image)),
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
        let options = CreateContainerOptions { name: Some(filler.clone()), ..Default::default() };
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
        let filters = HashMap::from([("label".to_string(), vec![mine])]);
        let volumes = self
            .docker
            .list_volumes(Some(ListVolumesOptions { filters: Some(filters) }))
            .await
            .ok()
            .and_then(|v| v.volumes)
            .unwrap_or_default();
        let current = self.node.as_ref().map(|n| n.digest.as_str());
        for v in volumes {
            if v.labels.get(LABEL_NODE).map(String::as_str) != current {
                let _ = self.docker.remove_volume(&v.name, None::<RemoveVolumeOptions>).await;
            }
        }
    }

    /// Remove the containers, networks and volumes with this label.
    async fn remove_labelled(&self, label: &str) {
        let filters = HashMap::from([("label".to_string(), vec![label.to_string()])]);
        let containers = self
            .docker
            .list_containers(Some(ListContainersOptions { all: true, filters: Some(filters.clone()), ..Default::default() }))
            .await
            .unwrap_or_default();
        for c in containers {
            if let Some(id) = c.id {
                let options = RemoveContainerOptions { force: true, v: true, ..Default::default() };
                if let Err(e) = self.docker.remove_container(&id, Some(options)).await {
                    warn!(container = %id, error = %e, "couldn't remove a job's container");
                }
            }
        }
        let networks = self.docker.list_networks(Some(ListNetworksOptions { filters: Some(filters.clone()) })).await.unwrap_or_default();
        for n in networks {
            if let Some(id) = n.id
                && let Err(e) = self.docker.remove_network(&id).await
            {
                warn!(network = %id, error = %e, "couldn't remove a job's network");
            }
        }
        let volumes = self
            .docker
            .list_volumes(Some(ListVolumesOptions { filters: Some(filters) }))
            .await
            .ok()
            .and_then(|v| v.volumes)
            .unwrap_or_default();
        for v in volumes {
            if let Err(e) = self.docker.remove_volume(&v.name, Some(RemoveVolumeOptions { force: true })).await {
                warn!(volume = %v.name, error = %e, "couldn't remove a job's volume");
            }
        }
    }
}

/// Pull `image` unless the pull policy says it's there already.
async fn pull(docker: &Docker, policy: PullPolicy, image: &Image, log: &Log) -> Result<(), Failure> {
    let name = with_tag(&image.name);
    let present = docker.inspect_image(&name, None::<bollard::query_parameters::InspectImageOptions>).await.is_ok();
    match policy {
        PullPolicy::IfNotPresent if present => {
            log.line(&format!("Using image {name}"));
            return Ok(());
        }
        PullPolicy::Never if present => return Ok(()),
        PullPolicy::Never => {
            return Err(fail(
                FailureReason::ImagePullFailure,
                format!("image {name} isn't on this runner, and its pull policy is `never`"),
            ));
        }
        _ => {}
    }
    log.line(&format!("Pulling image {name}"));
    let credentials = image.credentials.as_ref().map(|c| DockerCredentials {
        username: Some(c.username.clone()),
        password: Some(c.password.clone()),
        serveraddress: Some(c.registry.clone()),
        ..Default::default()
    });
    let options = CreateImageOptions { from_image: Some(name.clone()), ..Default::default() };
    let mut stream = docker.create_image(Some(options), None, credentials);
    while let Some(item) = stream.next().await {
        if let Err(e) = item {
            return Err(fail(FailureReason::ImagePullFailure, format!("pulling {name}: {e}")));
        }
    }
    Ok(())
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
        let image = self.docker.inspect_image(tag, None::<bollard::query_parameters::InspectImageOptions>).await.ok();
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
        let Ok(i) = self.docker.inspect_image(id, None::<bollard::query_parameters::InspectImageOptions>).await else { return };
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

/// Why the job may not use `reference` (a function, or a `docker://`
/// image; `source`, its name as `ci.action_sources` reads it, when the
/// runner checks that), if it may not.
fn refused(job: &Job, pulls: &mut crate::functions::JobPulls, reference: &str, source: Option<&str>, what: &str) -> Option<String> {
    if !pulls.admit(reference) {
        return Some(format!("The {what} {reference} is one too many: a job uses at most {MAX_FUNCTIONS} functions and actions"));
    }
    match source {
        Some(s) if !forgust_runner_protocol::job::action_allowed(&job.action_sources, s) => {
            Some(format!("The {what} {reference} isn't from a source this instance allows (`ci.action_sources`)"))
        }
        _ => None,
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

/// The digest `name` was pulled at, from the engine: its repository's,
/// None for an image no registry gave.
async fn repo_digest(docker: &Docker, name: &str) -> Option<String> {
    let repo = forgust_oci::ImageRef::parse(name).ok()?.name();
    let digests = docker.inspect_image(name, None::<bollard::query_parameters::InspectImageOptions>).await.ok()?.repo_digests?;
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

fn human(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 3600, s % 3600 / 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_builds_layers_are_read_from_its_output() {
        assert_eq!(layer_of("Step 2/3 : COPY a /a\n ---> 1a2b3c4d5e6f\n").as_deref(), Some("1a2b3c4d5e6f"));
        assert_eq!(layer_of("--> 0123456789ab\n").as_deref(), Some("0123456789ab"));
        assert_eq!(layer_of(" ---> Running in 1a2b3c4d5e6f\n"), None);
        assert!(in_folder("../Dockerfile").is_err() && in_folder("/Dockerfile").is_err());
        assert_eq!(in_folder("docker/Dockerfile").unwrap(), ("docker".into(), "Dockerfile".into()));
    }

    #[test]
    fn pinned_images_lose_their_tag() {
        let d = format!("sha256:{}", "a".repeat(64));
        assert_eq!(pinned("alpine:3.22", &d), format!("docker.io/library/alpine@{d}"));
        assert_eq!(pinned("localhost:5000/a/b:1", &d), format!("localhost:5000/a/b@{d}"));
        assert_eq!(pinned(&format!("ghcr.io/a/b@{d}"), &d), format!("ghcr.io/a/b@{d}"));
    }

    #[test]
    fn images_get_a_tag() {
        assert_eq!(with_tag("alpine"), "alpine:latest");
        assert_eq!(with_tag("alpine:3.20"), "alpine:3.20");
        assert_eq!(with_tag("localhost:5000/team/app"), "localhost:5000/team/app:latest");
        assert_eq!(with_tag("rust@sha256:abc"), "rust@sha256:abc");
        assert_eq!(sanitize("my db"), "my-db");
        assert_eq!(human(Duration::from_secs(3725)), "1h 2m");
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
