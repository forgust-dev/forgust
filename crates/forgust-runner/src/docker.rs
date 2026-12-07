//! The Docker executor (RUN-9), for Docker and rootless Podman.
//!
//! Per job: the images are pulled, the services start on a network of the
//! job's own and their health checks pass, then the job's container starts
//! with the step agent as its entrypoint. The agent is copied in through the
//! engine's API and spoken to over the container's attached stdin and stdout,
//! so nothing on this machine is bind-mounted: it works the same when the
//! runner itself runs in a container. The workspace is a volume of the job's.
//!
//! Everything a job creates is labelled with the runner and the job, and
//! removed by label when the job ends (and at start-up, for what a crash left).

use std::collections::HashMap;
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
    AttachContainerOptions, CreateContainerOptions, CreateImageOptions, InspectContainerOptions, KillContainerOptions,
    ListContainersOptions, ListNetworksOptions, ListVolumesOptions, LogsOptions, RemoveContainerOptions, RemoveVolumeOptions,
    StartContainerOptions, UploadToContainerOptions,
};
use forgust_runner_protocol::agent::{self, AgentFrame, AgentJob, Decoder, FromAgent, ToAgent};
use forgust_runner_protocol::job::{HealthCheck, Image, Job, Service};
use forgust_runner_protocol::message::{ExecutorKind, FailureReason, Outcome, Phase};
use futures::StreamExt;
use tokio::io::AsyncWriteExt;
use tracing::{debug, info, warn};

use crate::config::{self, PullPolicy};
use crate::executor::{Cancel, Executor, JobResult, Log};

const LABEL_RUNNER: &str = "dev.forgust.runner";
const LABEL_JOB: &str = "dev.forgust.job";
/// After a cancel, how long the agent has to run `when: always` steps.
const CANCEL_GRACE: Duration = Duration::from_secs(30);

pub struct DockerExecutor {
    inner: Arc<Inner>,
}

struct Inner {
    docker: Docker,
    cfg: config::Docker,
    runner_id: i64,
    /// The agent's binary, copied into every job.
    /// The step agent, as the archive copied into each job's container.
    agent_tar: bytes::Bytes,
    nano_cpus: Option<i64>,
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
        let inner = Inner { docker, cfg: d.clone(), runner_id: cfg.runner_id, agent_tar, nano_cpus };
        inner.remove_labelled(&format!("{LABEL_RUNNER}={}", cfg.runner_id)).await;
        Ok(Self { inner: Arc::new(inner) })
    }
}

/// A job's service's container.
fn service_container(prefix: &str, s: &Service) -> String {
    format!("{prefix}-svc-{}", sanitize(&s.name))
}

/// One message to the step agent: a JSON line on its stdin.
async fn send_line(input: &mut (impl tokio::io::AsyncWrite + Unpin), msg: &ToAgent) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(msg).expect("messages serialize");
    line.push(b'\n');
    input.write_all(&line).await?;
    input.flush().await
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
            log.phase(Phase::Cleanup);
            inner.remove_labelled(&label).await;
            result
        })
    }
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

    async fn job(&self, job: &Job, log: &Log, mut cancel: Cancel) -> Result<JobResult, Failure> {
        log.phase(Phase::Prepare);
        log.line(&format!("\x1b[1mRunning with forgust-runner {} (Docker executor)\x1b[0m", env!("CARGO_PKG_VERSION")));

        log.phase(Phase::ImagePull);
        // at once: the job waits for the slowest, not for the sum
        let images = std::iter::once(&job.image).chain(job.services.iter().map(|s| &s.image));
        futures::future::try_join_all(images.map(|i| self.pull(i, log))).await?;
        if cancel.is_cancelled() {
            return Ok(JobResult::canceled());
        }

        let prefix = format!("forgust-job-{}", job.id);
        let (network, own_network) = match &self.cfg.network_mode {
            Some(mode) => (mode.clone(), false),
            None => {
                let name = format!("{prefix}-net");
                self.docker
                    .create_network(NetworkCreateRequest { name: name.clone(), labels: Some(self.labels(job)), ..Default::default() })
                    .await
                    .map_err(|e| system(format!("creating the job's network: {e}")))?;
                (name, true)
            }
        };
        let volume = format!("{prefix}-workspace");
        self.docker
            .create_volume(VolumeCreateRequest { name: Some(volume.clone()), labels: Some(self.labels(job)), ..Default::default() })
            .await
            .map_err(|e| system(format!("creating the workspace volume: {e}")))?;

        if !job.services.is_empty() {
            log.phase(Phase::Services);
            futures::future::try_join_all(job.services.iter().map(|s| self.start_service(job, s, &prefix, &network, own_network, log)))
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

        self.run_agent(job, &prefix, &network, &volume, log, &mut cancel).await
    }

    async fn pull(&self, image: &Image, log: &Log) -> Result<(), Failure> {
        let name = with_tag(&image.name);
        let present = self.docker.inspect_image(&name, None::<bollard::query_parameters::InspectImageOptions>).await.is_ok();
        match self.cfg.pull_policy {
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
        let mut stream = self.docker.create_image(Some(options), None, credentials);
        while let Some(item) = stream.next().await {
            if let Err(e) = item {
                return Err(fail(FailureReason::ImagePullFailure, format!("pulling {name}: {e}")));
            }
        }
        Ok(())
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

    async fn run_agent(
        &self,
        job: &Job,
        prefix: &str,
        network: &str,
        volume: &str,
        log: &Log,
        cancel: &mut Cancel,
    ) -> Result<JobResult, Failure> {
        let name = format!("{prefix}-main");
        // the image's user runs the steps; the agent starts as root to hand it the workspace
        let image_user = self
            .docker
            .inspect_image(&with_tag(&job.image.name), None::<bollard::query_parameters::InspectImageOptions>)
            .await
            .ok()
            .and_then(|i| i.config)
            .and_then(|c| c.user)
            .filter(|u| !u.is_empty() && !matches!(u.as_str(), "root" | "0" | "0:0" | "root:root"));
        let body = ContainerCreateBody {
            user: image_user.as_ref().map(|_| "0:0".to_string()),
            image: Some(with_tag(&job.image.name)),
            entrypoint: Some(vec![agent::AGENT_PATH.to_string()]),
            cmd: Some(vec![]),
            working_dir: Some(agent::WORKSPACE.to_string()),
            labels: Some(self.labels(job)),
            open_stdin: Some(true),
            stdin_once: Some(true),
            attach_stdin: Some(true),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            tty: Some(false),
            host_config: Some(HostConfig {
                network_mode: Some(network.to_string()),
                mounts: Some(vec![Mount {
                    target: Some(agent::WORKSPACE.to_string()),
                    source: Some(volume.to_string()),
                    typ: Some(MountType::VOLUME),
                    ..Default::default()
                }]),
                nano_cpus: self.nano_cpus,
                memory: self.cfg.memory_mb.map(|m| (m * 1024 * 1024) as i64),
                ..Default::default()
            }),
            ..Default::default()
        };
        let options = CreateContainerOptions { name: Some(name.clone()), ..Default::default() };
        self.docker.create_container(Some(options), body).await.map_err(|e| system(format!("creating the job's container: {e}")))?;
        self.docker
            .upload_to_container(
                &name,
                Some(UploadToContainerOptions { path: "/".into(), ..Default::default() }),
                bollard::body_full(self.agent_tar.clone()),
            )
            .await
            .map_err(|e| system(format!("copying the step agent into the job's container: {e}")))?;
        let attach = AttachContainerOptions { stream: true, stdin: true, stdout: true, stderr: true, ..Default::default() };
        let bollard::container::AttachContainerResults { mut output, mut input } = self
            .docker
            .attach_container(&name, Some(attach))
            .await
            .map_err(|e| system(format!("attaching to the job's container: {e}")))?;
        self.docker
            .start_container(&name, None::<StartContainerOptions>)
            .await
            .map_err(|e| system(format!("starting the job's container: {e}")))?;

        let start = ToAgent::Start(AgentJob {
            workspace: agent::WORKSPACE.into(),
            env: job.env.clone(),
            token: job.token.clone(),
            user: image_user,
            steps: job.steps.clone(),
        });
        send_line(&mut input, &start).await.map_err(|e| system(format!("sending the job to the step agent: {e}")))?;

        let mut decoder = Decoder::default();
        let mut canceled_at: Option<tokio::time::Instant> = None;
        let mut done: Option<FromAgent> = None;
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
                                Ok(Some(AgentFrame::Event(FromAgent::StepStarted { id }))) => log.phase(Phase::Step { id }),
                                Ok(Some(AgentFrame::Event(FromAgent::StepEnded { .. }))) => {}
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
                    // the agent may be gone already: the stream's end says so
                    let _ = send_line(&mut input, &ToAgent::Cancel).await;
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
        drop(input);
        match done {
            Some(FromAgent::Done { outcome: Outcome::Success, .. }) => Ok(JobResult::success()),
            Some(FromAgent::Done { outcome: Outcome::Canceled, .. }) => Ok(JobResult::canceled()),
            Some(FromAgent::Done { outcome: Outcome::Failed, failure_reason, exit_code }) => {
                Ok(JobResult::failed(failure_reason.unwrap_or(FailureReason::ScriptFailure), exit_code))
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

    /// A tar of `/forgust/agent`, for the job's container.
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
    fn images_get_a_tag() {
        assert_eq!(with_tag("alpine"), "alpine:latest");
        assert_eq!(with_tag("alpine:3.20"), "alpine:3.20");
        assert_eq!(with_tag("localhost:5000/team/app"), "localhost:5000/team/app:latest");
        assert_eq!(with_tag("rust@sha256:abc"), "rust@sha256:abc");
        assert_eq!(sanitize("my db"), "my-db");
        assert_eq!(human(Duration::from_secs(3725)), "1h 2m");
    }
}
