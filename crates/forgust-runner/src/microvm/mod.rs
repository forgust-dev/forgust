//! The micro-VM executor (RUN-8): each job with an image runs in a virtual
//! machine of its own, on `/dev/kvm`, with Cloud Hypervisor (ADR-0030).
//!
//! The guest is our kernel and the step agent, its init: no distribution. The
//! job's root is its image's disk ([`image`]), read-only, under an empty disk
//! of the job's own. The runner speaks to the agent over vsock, as it does
//! over a container's stdin and stdout. The VM is killed when the job ends,
//! its disk removed.
//!
//! The runner needs no root: `/dev/kvm`, `/dev/net/tun` and user namespaces.
//!
//! A job's services run in its VM, beside it ([`service`]).
//!
//! Docker actions run there too ([`action`]).
//!
//! Not there yet: snapshots (each job boots its VM), arm64.

mod action;
mod cgroup;
mod console;
mod image;
mod service;
mod vmm;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use forgust_runner_protocol::agent::{self, AgentJob, ContainerRun};
use forgust_runner_protocol::job::{Image, Job};
use forgust_runner_protocol::message::{CacheUsage, DiskUse, ExecutorKind, FailureReason, HostUsage, JobLimits, Phase};
use forgust_runner_protocol::vm::{self, Names, ToGuest};
use futures::StreamExt;
use tokio::sync::mpsc;
use tracing::{info, warn};

use self::image::{ImageDisk, Images, Meta, empty_disk};
use self::vmm::{Disk, Parts, Spec, Vm};
use crate::actions::{Containers, Say, want};
use crate::agent_session::{
    AgentOut, AgentOutput, CANCEL_GRACE, Failure, Place, Shared, SharedActions, ToStdin, agent_job, bounded, fail, seed_missed, system,
};
use crate::config;
use crate::executor::{Cancel, Executor, JobResult, Log};
use crate::functions::JobPulls;
use crate::mirror::Seed;
use crate::node::NodeRuntime;

/// The longest `[microvm] dir`.
const MAX_DIR: usize = 107 - "/images/.incoming-123456/vsock.sock".len();

pub struct MicrovmExecutor {
    inner: Arc<Inner>,
}

struct Inner {
    cfg: config::Microvm,
    parts: Parts,
    images: Images,
    /// The jobs' directories, by id.
    jobs: PathBuf,
    shared: Shared,
    node: Option<NodeRuntime>,
    runner_id: i64,
    /// Held: another runner here would kill this one's VMs as leftovers.
    _lock: std::fs::File,
}

impl MicrovmExecutor {
    /// The executor of `[microvm]`: refused, saying what is missing, on a
    /// host that can't run its VMs. What an earlier run left goes.
    pub fn new(cfg: &config::Config, shared: Shared) -> Result<Self> {
        let c = cfg.microvm.clone();
        check_host()?;
        anyhow::ensure!(c.cpus > 0 && c.memory_mb >= 256 && c.disk_gb > 0, "[microvm]: a VM has at least 1 CPU, 256 MB and 1 GB of disk");
        let exe = std::env::current_exe().context("finding this binary")?;
        let bin = match &c.bin_dir {
            Some(d) => d.clone(),
            None => exe.parent().and_then(Path::parent).unwrap_or(Path::new("/")).join("lib/forgust-runner-microvm"),
        };
        let part = |name: &str| {
            let p = std::path::absolute(bin.join(name))?;
            anyhow::ensure!(p.is_file(), "[microvm] needs {} (`bin_dir`)", p.display());
            Ok(p)
        };
        let dir = std::path::absolute(c.dir.clone().unwrap_or_else(|| PathBuf::from("microvm")))?;
        // a socket's path is 107 bytes at most: `images/.incoming-…/vsock.sock` is the longest
        anyhow::ensure!(
            dir.as_os_str().len() <= MAX_DIR,
            "[microvm] dir ({}) is longer than {MAX_DIR} bytes: choose a shorter one",
            dir.display()
        );
        let jobs = dir.join("jobs");
        std::fs::create_dir_all(&jobs).with_context(|| format!("creating {}", jobs.display()))?;
        let lock = std::fs::File::create(dir.join(".lock"))?;
        lock.try_lock().with_context(|| format!("{} is another runner's: give each its own `[microvm] dir`", dir.display()))?;
        vmm::kill_under(&dir);
        for old in std::fs::read_dir(&jobs)?.flatten() {
            std::fs::remove_dir_all(old.path()).with_context(|| format!("removing {}", old.path().display()))?;
        }
        let agent = c.agent.clone().unwrap_or_else(|| exe.with_file_name("forgust-runner-agent"));
        let binary = std::fs::read(&agent).with_context(|| format!("reading the step agent at {}", agent.display()))?;
        anyhow::ensure!(is_static(&binary), "the step agent at {} isn't a static binary: a VM has no libraries for it", agent.display());
        let parts = Parts {
            cloud_hypervisor: part("cloud-hypervisor")?,
            kernel: part("vmlinux")?,
            pasta: part("pasta")?,
            initramfs: dir.join("initramfs"),
            groups: cgroup::Groups::own(),
        };
        std::fs::write(&parts.initramfs, initramfs(&binary)).context("writing the guest's initramfs")?;
        let images = Images::new(dir.join("images"), Duration::from_secs(u64::from(cfg.cache.max_age_days) * 86400))?;
        let node = NodeRuntime::find(cfg.node_dir.as_deref()).context("the Node for JavaScript actions")?;
        shared.host.add(DiskUse::Jobs, dir.clone());
        info!(slots = c.slots, cpus = c.cpus, memory_mb = c.memory_mb, dir = %dir.display(), "micro-VM executor ready");
        Ok(Self { inner: Arc::new(Inner { cfg: c, parts, images, jobs, shared, node, runner_id: cfg.runner_id, _lock: lock }) })
    }
}

impl Executor for MicrovmExecutor {
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::MicroVm
    }

    fn slots(&self) -> u32 {
        self.inner.cfg.slots
    }

    fn stop_grace(&self) -> Duration {
        CANCEL_GRACE + Duration::from_secs(15)
    }

    fn limits(&self) -> JobLimits {
        JobLimits { cpu_millis: Some(self.inner.cfg.cpus.saturating_mul(1000)), memory_bytes: Some(self.inner.cfg.memory_mb << 20) }
    }

    fn cache_usage(&self) -> Option<CacheUsage> {
        Some(self.inner.shared.cache_usage())
    }

    fn host_usage(&self) -> Option<HostUsage> {
        self.inner.shared.host.usage()
    }

    fn run(&self, job: Job, log: Log, cancel: Cancel) -> Pin<Box<dyn Future<Output = JobResult> + Send>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let dir = inner.jobs.join(job.id.to_string());
            // its VM is killed with it, however it ends
            let result = bounded(&job, &log, inner.job(&job, &dir, &log, cancel)).await;
            log.finished(result.clone());
            log.slot_free();
            if let Err(e) = tokio::fs::remove_dir_all(&dir).await
                && e.kind() != std::io::ErrorKind::NotFound
            {
                warn!(job = %job.id, dir = %dir.display(), error = %e, "couldn't remove a job's directory");
            }
            inner.shared.transfers.late_uploads(job.id).await;
            result
        })
    }
}

impl Inner {
    /// `image`'s disk; `own_registry`, the server's, for a job's image.
    async fn image(&self, image: &Image, own_registry: Option<&str>, log: &Log) -> Result<ImageDisk> {
        self.images.get(image, own_registry, (&self.shared.functions, &self.parts), log).await
    }

    async fn job(self: &Arc<Self>, job: &Job, dir: &Path, log: &Log, mut cancel: Cancel) -> Result<JobResult, Failure> {
        log.phase(Phase::Prepare);
        log.line(&format!("\x1b[1mRunning with forgust-runner {} (micro-VM executor)\x1b[0m", env!("CARGO_PKG_VERSION")));
        let Some(image) = &job.image else {
            return Err(fail(FailureReason::RunnerConfigurationError, "the job has no image: only a host runner's shell runs it"));
        };
        if job.services.len() > vm::MAX_SERVICES {
            let why = format!("a job has at most {} services on this runner", vm::MAX_SERVICES);
            return Err(fail(FailureReason::RunnerConfigurationError, why));
        }
        log.phase(Phase::ImagePull);
        let functions = &self.shared.functions;
        let node = async {
            let node = self.node.as_ref()?;
            let disk = self.images.node(node, functions, &self.parts).await;
            disk.inspect_err(|e| log.line(&format!("\x1b[33;1mJavaScript actions can't run in this job: {e:#}\x1b[0m"))).ok()
        };
        let pull = |image| async move {
            let pulled = self.image(image, job.own_registry.as_deref(), log).await;
            pulled.map_err(|e| fail(FailureReason::ImagePullFailure, format!("image {}: {e:#}", image.name)))
        };
        let services = futures::future::try_join_all(job.services.iter().map(|s| pull(&s.image)));
        let pulls = futures::future::try_join(pull(image), services);
        let (pulled, node, seed) = tokio::select! {
            r = async { futures::join!(pulls, node, self.shared.seed(job, log)) } => r,
            () = cancel.cancelled() => return Ok(JobResult::canceled()),
        };
        let (image, services) = pulled?;
        let Started { vm, seeded, names, conn } = tokio::select! {
            r = self.start(job, dir, log, &image, &services, node.as_deref(), seed) => r?,
            () = cancel.cancelled() => return Ok(JobResult::canceled()),
        };
        let (from, to) = conn.into_split();
        // what the agent says out of its frames is on the VM's console
        let output: AgentOutput = Box::pin(
            tokio_util::io::ReaderStream::with_capacity(from, 256 << 10).map(|r| r.map(AgentOut::Stdout).map_err(|e| e.to_string())),
        );
        let start = AgentJob {
            user: image.meta.user,
            node: node.and(self.node.as_ref()).map(|n| agent::AgentNode { dir: agent::NODE_PATH.into(), version: n.version.clone() }),
            checkout_helper: true,
            // its disk is the VM's: a transfer comes on the connection
            out_dir: None,
            github_dir: Some(agent::GITHUB_DIR.into()),
            ..agent_job(job, agent::WORKSPACE.into(), seeded)
        };
        let at = action::Place { inner: self.clone(), job: Arc::new(job.clone()), vm: Arc::new(vm), names, built: Default::default() };
        let mut place = VmPlace { at, containers: Containers::default() };
        self.shared.run(job, start, output, to, &mut place, log, &mut cancel).await
    }

    /// The job's VM, its services healthy, its step agent waiting for the job.
    #[allow(clippy::too_many_arguments)]
    async fn start(
        &self,
        job: &Job,
        dir: &Path,
        log: &Log,
        image: &ImageDisk,
        services: &[ImageDisk],
        node: Option<&Path>,
        seed: Option<Seed>,
    ) -> Result<Started, Failure> {
        let broken = |e: anyhow::Error| system(format!("starting the job's VM: {e:#}"));
        log.phase(Phase::ContainerStart);
        let own = dir.join("disk.ext4");
        let made = async {
            let _ = tokio::fs::remove_dir_all(dir).await;
            tokio::fs::create_dir(dir).await?;
            empty_disk(&own, self.cfg.disk_gb << 30).await
        };
        made.await.map_err(broken)?;
        let mut disks = vec![Disk { path: image.disk.clone(), read_only: true }, Disk { path: own, read_only: false }];
        // where the guest finds a disk; two services of an image share its
        let mut device = |path: &Path| {
            let at = disks.iter().position(|d| d.path == path).unwrap_or_else(|| {
                disks.push(Disk { path: path.to_owned(), read_only: true });
                disks.len() - 1
            });
            format!("/dev/vd{}", char::from(b'a' + at as u8))
        };
        let node = node.map(&mut device);
        let devices: Vec<String> = services.iter().map(|s| device(&s.disk)).collect();
        let spec = Spec { mode: vm::MODE_JOB, cpus: self.cfg.cpus, memory_mb: self.cfg.memory_mb, disks, node };
        let vm = Vm::start(&self.parts, dir, &spec).map_err(broken)?;
        let names = service::names(&job.services);
        if !services.is_empty() {
            log.phase(Phase::Services);
            service::start(&vm, job, services, &devices, &names, log).await?;
        }
        // the runner's copy of the repository, as the services start
        let seeded = match seed {
            Some(s) => {
                let sent = vm.unpack(&format!("{}{}", vm::JOB_ROOT, agent::WORKSPACE), false, |tx| s.send(tx)).await;
                sent.map_err(|e| seed_missed(log, format!("{e:#}"))).is_ok()
            }
            None => false,
        };
        service::healthy(&vm, job, log).await?;
        let mut env = with_path(&image.meta);
        if !env.iter().any(|(k, _)| k == "HOME") {
            env.push(("HOME".into(), "/root".into()));
        }
        let conn = vm.send(&ToGuest::Run { env, names: names.clone() }).await.map_err(broken)?;
        Ok(Started { vm, seeded, names, conn })
    }
}

/// A job's VM, and the connection to its step agent.
struct Started {
    vm: Vm,
    seeded: bool,
    names: Names,
    conn: tokio::net::UnixStream,
}

/// The image's environment, with the `PATH` an engine gives it when it has none.
fn with_path(image: &Meta) -> Vec<(String, String)> {
    let mut env = image.env.clone();
    if !env.iter().any(|(k, _)| k == "PATH") {
        env.push(("PATH".into(), crate::shell::PATH.into()));
    }
    env
}

/// Where this host's own tools are: a service's `PATH` may leave out the administrator's.
fn tools_path() -> String {
    format!("{}:/usr/sbin:/sbin", std::env::var("PATH").unwrap_or_default())
}

struct VmPlace {
    at: action::Place,
    containers: Containers,
}

impl Drop for VmPlace {
    /// Whatever a Docker action's task still holds of it.
    fn drop(&mut self) {
        self.at.vm.kill();
    }
}

impl Place for VmPlace {
    async fn container(
        &mut self,
        run: ContainerRun,
        pulls: &mut JobPulls,
        actions: &SharedActions,
        to_agent: &mpsc::Sender<ToStdin>,
        log: &Log,
    ) {
        // what the runner says in the step goes through the agent, which masks it
        let say = Say::of(&run, to_agent);
        let Some(n) = self.containers.next(&say, log).await else { return };
        let (at, state, log) = (self.at.clone(), actions.clone(), log.clone());
        let want = want(
            &at.inner.shared.functions,
            (at.inner.runner_id, at.inner.cfg.git_image.as_deref()),
            &at.job,
            &run.image,
            pulls,
            actions,
            n,
        );
        self.containers.started(run.id, |stopped| tokio::spawn(at.run(n, run, want, (state, stopped), say, log)));
    }

    fn stop_container(&mut self, id: u32) {
        self.containers.stop(id);
    }

    async fn kill(&self) {
        self.at.vm.kill();
    }

    async fn ended(&mut self) -> Failure {
        warn!("a job's VM ended unexpectedly: {}", self.at.vm.said());
        system("the job's VM stopped unexpectedly")
    }
}

/// Whether this host can run VMs as this user: what is missing, else.
fn check_host() -> Result<()> {
    anyhow::ensure!(std::env::consts::ARCH == "x86_64", "[microvm] runs on x86_64 only for now");
    // SAFETY: geteuid has no preconditions
    // pasta gives root up for `nobody`, who can't read the runner's files
    anyhow::ensure!(unsafe { libc::geteuid() } != 0, "[microvm] needs a runner that isn't root (a user of the `kvm` group)");
    for dev in ["/dev/kvm", "/dev/net/tun"] {
        std::fs::File::options()
            .read(true)
            .write(true)
            .open(dev)
            .with_context(|| format!("[microvm] needs {dev}, open to the runner's user (for /dev/kvm, usually the `kvm` group)"))?;
    }
    for tool in ["ip", "mke2fs"] {
        let found = std::env::split_paths(&tools_path()).any(|d| d.join(tool).is_file());
        anyhow::ensure!(found, "[microvm] needs `{tool}` ({})", if tool == "ip" { "iproute2" } else { "e2fsprogs" });
    }
    Ok(())
}

/// Whether an ELF binary asks for no interpreter (`PT_INTERP`).
fn is_static(elf: &[u8]) -> bool {
    let u16_at = |i: usize| elf.get(i..i + 2).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])));
    let headers = || {
        let at = usize::try_from(u64::from_le_bytes(elf.get(32..40)?.try_into().ok()?)).ok()?;
        let (size, count) = (u16_at(54)?, u16_at(56)?);
        (0..count).map(|i| elf.get(at.checked_add(i * size)?..)?.get(..4)).collect::<Option<Vec<_>>>()
    };
    elf.starts_with(b"\x7fELF\x02\x01") && headers().is_some_and(|h| h.iter().all(|kind| **kind != [3, 0, 0, 0]))
}

/// The guest's initramfs, a cpio archive (`newc`): the agent as `/init`, and
/// the console it says its errors on.
fn initramfs(agent: &[u8]) -> Vec<u8> {
    const DIR: u32 = 0o040755;
    let mut out = Vec::with_capacity(agent.len() + 1024);
    let mut add = |ino: u32, name: &str, mode: u32, device: (u32, u32), data: &[u8]| {
        let head = [ino, mode, 0, 0, 1, 0, data.len() as u32, 0, 0, device.0, device.1, name.len() as u32 + 1, 0];
        out.extend_from_slice(b"070701");
        for v in head {
            out.extend_from_slice(format!("{v:08x}").as_bytes());
        }
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.resize(out.len().next_multiple_of(4), 0);
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    };
    add(1, "dev", DIR, (0, 0), &[]);
    add(2, "dev/console", 0o020600, (5, 1), &[]);
    add(3, "init", 0o100755, (0, 0), agent);
    add(0, "TRAILER!!!", 0, (0, 0), &[]);
    out
}

#[cfg(test)]
mod tests;
