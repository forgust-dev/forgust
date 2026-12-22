//! The shell executor (RUN-10): jobs without an image run on this host,
//! for hosts without containers or KVM (most cloud VMs, bench machines).
//!
//! Per job, a directory of its own under `[shell] dir` (`workspace`,
//! `tmp` as its `TMPDIR`, `out` for the agent's packed transfers), owned
//! by `[shell] user`. The runner, root, starts the step agent there as
//! that user, in a session of its own, with a plain environment; the agent
//! is spoken to over its stdin and stdout, as in a container. When the job
//! ends, what its steps left running in that session is killed, and the
//! directory removed.
//!
//! No isolation: the steps run on the host, as that user, with its
//! network. For trusted code only. The user is neither root nor the
//! runner's own, so a job can't read the runner's key or its caches.
//! Docker actions need an engine: they fail, saying so.

use std::ffi::CString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use forgust_runner_protocol::agent::{self, AgentJob, ContainerRun, ToAgent};
use forgust_runner_protocol::job::Job;
use forgust_runner_protocol::message::{CacheUsage, DiskUse, ExecutorKind, FailureReason, HostUsage};
use futures::StreamExt;
use futures::future::BoxFuture;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::agent_session::{
    AgentOut, AgentOutput, CANCEL_GRACE, Failure, Place, Shared, SharedActions, ToStdin, agent_job, bounded, fail, seed_missed, system,
};
use crate::config;
use crate::executor::{Cancel, Executor, JobResult, Log};
use crate::functions::JobPulls;
use crate::node::NodeRuntime;

/// The `PATH` of a job's agent, and so of its steps, before the job's own.
pub(crate) const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

pub struct ShellExecutor {
    inner: Arc<Inner>,
}

struct Inner {
    slots: u32,
    dir: PathBuf,
    agent: PathBuf,
    /// Who runs the steps; None: the runner's own user (tests only).
    user: Option<JobUser>,
    shared: Shared,
    node: Option<NodeRuntime>,
}

/// A user of this host, as the steps run.
#[derive(Debug, Clone)]
pub(crate) struct JobUser {
    name: String,
    uid: u32,
    gid: u32,
    groups: Vec<libc::gid_t>,
    home: String,
}

impl ShellExecutor {
    /// The shell executor of `[shell]`: refused unless the runner is root
    /// and `user` is another user, neither root nor the runner's own.
    pub fn new(cfg: &config::Config, shared: Shared) -> Result<Self> {
        let spec = cfg.shell.user.as_deref().context("[shell] user is required: who runs the steps (not root, not the runner's user)")?;
        Self::build(cfg, shared, Some(JobUser::for_jobs(spec)?))
    }

    /// The shell executor running jobs as the runner's own user, without
    /// the checks of [`ShellExecutor::new`]: for tests, which can't be root.
    #[cfg(any(test, feature = "test-support"))]
    pub fn as_runner_user_for_tests(cfg: &config::Config, shared: Shared) -> Result<Self> {
        Self::build(cfg, shared, None)
    }

    fn build(cfg: &config::Config, shared: Shared, user: Option<JobUser>) -> Result<Self> {
        let dir = cfg.shell.dir.clone().unwrap_or_else(|| PathBuf::from("builds"));
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        crate::remove_in_background(leftovers(&dir)?);
        shared.host.add(DiskUse::Jobs, dir.clone());
        let agent = match &cfg.shell.agent {
            Some(p) => p.clone(),
            None => std::env::current_exe().context("finding this binary")?.with_file_name("forgust-runner-agent"),
        };
        anyhow::ensure!(agent.is_file(), "no step agent at {}", agent.display());
        let node = NodeRuntime::find(cfg.node_dir.as_deref()).context("the Node for JavaScript actions")?;
        let as_user = user.as_ref().map_or("(the runner's)", |u| u.name.as_str());
        info!(slots = cfg.shell.slots, dir = %dir.display(), user = as_user, "shell executor ready");
        Ok(Self { inner: Arc::new(Inner { slots: cfg.shell.slots, dir, agent, user, shared, node }) })
    }
}

impl Executor for ShellExecutor {
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Host
    }

    fn slots(&self) -> u32 {
        self.inner.slots
    }

    /// The agent's grace for `when: always` steps, then the directory to remove.
    fn stop_grace(&self) -> Duration {
        CANCEL_GRACE + Duration::from_secs(15)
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
            let dir = inner.dir.join(job.id.to_string());
            // the agent's session, once it started: however the job ends
            // (a timeout drops it), what runs in it is killed before its
            // directory goes
            let session = std::sync::OnceLock::new();
            let result = bounded(&job, &log, inner.job(&job, &dir, &log, cancel, &session)).await;
            log.finished(result.clone());
            if let Some(&sid) = session.get() {
                let _ = tokio::task::spawn_blocking(move || kill_session(sid)).await;
            }
            // nothing of it runs any more: removing its directory and sending
            // its shared caches don't hold back the next job
            log.slot_free();
            if let Err(e) = remove(dir.clone()).await {
                warn!(job = %job.id, dir = %dir.display(), error = %e, "couldn't remove a job's directory");
            }
            inner.shared.transfers.late_uploads(job.id).await;
            result
        })
    }
}

impl Inner {
    /// Run `job` in `dir`; `session`, its agent's, once it started.
    async fn job(
        &self,
        job: &Job,
        dir: &Path,
        log: &Log,
        mut cancel: Cancel,
        session: &std::sync::OnceLock<i32>,
    ) -> Result<JobResult, Failure> {
        log.line(&format!("\x1b[1mRunning with forgust-runner {} (shell executor, on this host)\x1b[0m", env!("CARGO_PKG_VERSION")));
        // the server sends this executor only jobs without an image
        if job.image.is_some() || !job.services.is_empty() {
            return Err(fail(FailureReason::RunnerConfigurationError, "a host runner's shell runs only jobs without an image or services"));
        }
        // made, and the repository put in, as the runner's (the job's user
        // gets them only then: nothing the runner writes follows a path of
        // theirs); one left by an earlier run of the same job goes first
        remove(dir.to_owned()).await.map_err(|e| system(format!("removing the job's old directory: {e}")))?;
        let (workspace, tmp, out) = (dir.join("workspace"), dir.join("tmp"), dir.join("out"));
        let dirs = [dir.to_owned(), workspace.clone(), tmp.clone(), out.clone()];
        blocking(move || make_dirs(&dirs)).await.map_err(|e| system(format!("making the job's directory: {e}")))?;
        let seed = tokio::select! {
            s = self.shared.seed(job, log) => s,
            () = cancel.cancelled() => return Ok(JobResult::canceled()),
        };
        let seeded = match seed {
            Some(seed) => {
                let to = workspace.join(agent::SEED_DIR);
                blocking(move || seed.move_into(&to)).await.map_err(|e| seed_missed(log, e)).is_ok()
            }
            None => false,
        };
        if let Some(u) = &self.user {
            let (top, uid, gid) = (dir.to_owned(), u.uid, u.gid);
            blocking(move || chown_tree(&top, uid, gid))
                .await
                .map_err(|e| system(format!("giving the job's directory to its user: {e}")))?;
        }

        let mut child = self.spawn_agent(&workspace, &tmp).map_err(|e| system(format!("starting the step agent: {e:#}")))?;
        if let Some(sid) = child.id().and_then(|p| i32::try_from(p).ok()) {
            let _ = session.set(sid);
        }
        let stdout = child.stdout.take().ok_or_else(|| system("the step agent has no stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| system("the step agent has no stderr"))?;
        let input = child.stdin.take().ok_or_else(|| system("the step agent has no stdin"))?;
        let output: AgentOutput = Box::pin(futures::stream::select(
            tokio_util::io::ReaderStream::new(stdout).map(|r| r.map(AgentOut::Stdout).map_err(|e| e.to_string())),
            tokio_util::io::ReaderStream::new(stderr).map(|r| r.map(AgentOut::Stderr).map_err(|e| e.to_string())),
        ));
        let start = AgentJob {
            node: self.node.as_ref().map(|n| agent::AgentNode { dir: n.dir.display().to_string(), version: n.version.clone() }),
            out_dir: Some(out.display().to_string()),
            // the agent is the job's user already
            ..agent_job(job, workspace.display().to_string(), seeded)
        };
        let mut place = ShellPlace { out_file: out.join(agent::OUT_FILE_NAME), owner: self.user.as_ref().map(|u| u.uid), child };
        self.shared.run(job, start, output, input, &mut place, log, &mut cancel).await
    }

    /// The agent, as the job's user, in `workspace`, in a session of its
    /// own, with a plain environment: the steps get the job's over it.
    fn spawn_agent(&self, workspace: &Path, tmp: &Path) -> Result<tokio::process::Child> {
        let mut cmd = tokio::process::Command::new(&self.agent);
        cmd.current_dir(workspace)
            .env_clear()
            .env("PATH", PATH)
            .env("TMPDIR", tmp)
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // the job's user's, or (tests) the runner's own
        let ids = match &self.user {
            Some(u) => {
                cmd.env("HOME", &u.home).env("USER", &u.name).env("LOGNAME", &u.name);
                Some((u.groups.clone(), u.gid, u.uid))
            }
            None => {
                for k in ["HOME", "USER", "LOGNAME"] {
                    if let Some(v) = std::env::var_os(k) {
                        cmd.env(k, v);
                    }
                }
                None
            }
        };
        // SAFETY: between fork and exec only async-signal-safe calls, on data prepared before
        unsafe {
            cmd.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if let Some((groups, gid, uid)) = &ids
                    && (libc::setgroups(groups.len(), groups.as_ptr()) != 0 || libc::setgid(*gid) != 0 || libc::setuid(*uid) != 0)
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(cmd.spawn()?)
    }
}

/// A job's agent on this host, for its session.
struct ShellPlace {
    /// Where it packs outgoing transfers.
    out_file: PathBuf,
    /// The job's user, who alone may have written it; None: the runner's own (tests).
    owner: Option<u32>,
    child: tokio::process::Child,
}

impl Place for ShellPlace {
    /// The agent's file, in the job's directory: the runner, root, opens it
    /// only as a file of the job's user, never through a link (one to the
    /// runner's key would send it as the job's cache), nor waits on what
    /// isn't a file (a FIFO would hold it for ever).
    fn read_out(&self, tx: mpsc::Sender<Bytes>) -> BoxFuture<'static, Result<()>> {
        let (path, owner) = (self.out_file.clone(), self.owner);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let mut f = open_jobs_file(&path, owner)?;
                crate::transfer::copy_chunks(&mut f, &tx)?;
                anyhow::Ok(())
            })
            .await
            .context("reading the transfer")?
        })
    }

    async fn container(&mut self, run: ContainerRun, _: &mut JobPulls, _: &SharedActions, to_agent: &mpsc::Sender<ToStdin>, _: &Log) {
        // said in the step, through the agent, which masks it
        let why = "\x1b[31;1mDocker actions need a container engine: a host runner's shell runs none (give the job an `image:`)\x1b[0m\n";
        let _ = to_agent.send(ToStdin::Output(run.id, Bytes::from_static(why.as_bytes()))).await;
        let _ = to_agent.send(ToStdin::Line(ToAgent::ContainerEnded { id: run.id, exit_code: None })).await;
    }

    async fn ended(&mut self) -> Failure {
        match self.child.wait().await {
            Ok(s) => system(format!("the step agent ended unexpectedly ({s})")),
            Err(e) => system(format!("the step agent ended unexpectedly: {e}")),
        }
    }
}

/// `path` opened to read, as a regular file of `owner` (when set): not
/// through a link, and without waiting on a FIFO or a device. Blocking.
fn open_jobs_file(path: &Path, owner: Option<u32>) -> Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let meta = f.metadata()?;
    anyhow::ensure!(meta.is_file() && owner.is_none_or(|uid| meta.uid() == uid), "{} isn't the job's file", path.display());
    // a regular file: reads block as usual from now on
    // SAFETY: fcntl on a descriptor this function owns
    unsafe {
        let flags = libc::fcntl(f.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(f.as_raw_fd(), libc::F_SETFL, flags & !libc::O_NONBLOCK);
    }
    Ok(f)
}

/// What a crash left in `dir` (jobs' directories, by their id), moved out
/// of the way (the same job may come again at once): to remove. A `dir`
/// holding anything else is refused: it isn't the runner's alone, and
/// its files would go.
fn leftovers(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut old = Vec::new();
    for (n, e) in std::fs::read_dir(dir)?.flatten().enumerate() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(".old-") {
            old.push(e.path());
        } else if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) {
            let away = dir.join(format!(".old-{}-{n}", std::process::id()));
            std::fs::rename(e.path(), &away).with_context(|| format!("moving {}", e.path().display()))?;
            old.push(away);
        } else {
            anyhow::bail!("[shell] dir {} holds `{name}`, which isn't a job's: give the shell executor a folder of its own", dir.display());
        }
    }
    Ok(old)
}

/// `f`'s result, from a blocking thread.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> std::io::Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(std::io::Error::other)?
}

/// `dir` and what's in it, gone (or never there).
async fn remove(dir: PathBuf) -> std::io::Result<()> {
    blocking(move || match std::fs::remove_dir_all(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    })
    .await
}

impl JobUser {
    /// `spec`, to run jobs as: neither root nor the runner's own user, which
    /// is root, to switch to it.
    pub(crate) fn for_jobs(spec: &str) -> Result<Self> {
        let user = Self::resolve(spec)?;
        // SAFETY: geteuid has no preconditions
        let me = unsafe { libc::geteuid() };
        if user.uid == 0 {
            bail!("[shell] user `{spec}` is root: jobs would own this host");
        }
        if user.uid == me {
            bail!("[shell] user `{spec}` is the runner's own: jobs could read its key and caches");
        }
        if me != 0 {
            bail!("the shell executor needs the runner to run as root, to run jobs as `{spec}`");
        }
        Ok(user)
    }

    /// `spec`, a user's name or uid, from this host's user database.
    pub(crate) fn resolve(spec: &str) -> Result<Self> {
        let mut buf = vec![0u8; 16 * 1024];
        // SAFETY: zeroed passwd is a valid out-parameter for getpw*_r
        let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let rc = match spec.parse::<u32>() {
            // SAFETY: buffers live for the call; `found` points into `pw` on success
            Ok(uid) => unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr().cast(), buf.len(), &mut found) },
            Err(_) => {
                let name = CString::new(spec).context("a user's name has no NUL")?;
                // SAFETY: as above
                unsafe { libc::getpwnam_r(name.as_ptr(), &mut pw, buf.as_mut_ptr().cast(), buf.len(), &mut found) }
            }
        };
        if rc != 0 || found.is_null() {
            bail!("no user `{spec}` on this host");
        }
        // SAFETY: on success pw_name and pw_dir point to NUL-terminated strings in `buf`
        let (name, home) = unsafe {
            (
                std::ffi::CStr::from_ptr(pw.pw_name).to_string_lossy().into_owned(),
                std::ffi::CStr::from_ptr(pw.pw_dir).to_string_lossy().into_owned(),
            )
        };
        let cname = CString::new(name.clone()).context("a user's name has no NUL")?;
        let mut groups: Vec<libc::gid_t> = vec![0; 64];
        loop {
            let mut n = groups.len() as libc::c_int;
            // SAFETY: `groups` has room for `n` entries
            let rc = unsafe { libc::getgrouplist(cname.as_ptr(), pw.pw_gid, groups.as_mut_ptr(), &mut n) };
            if rc >= 0 {
                groups.truncate(n as usize);
                break;
            }
            if groups.len() >= 65536 {
                bail!("too many groups for `{name}`");
            }
            groups.resize(groups.len() * 4, 0);
        }
        Ok(Self { name, uid: pw.pw_uid, gid: pw.pw_gid, groups, home })
    }
}

/// `dirs`, in order, private to the runner (its job's user gets them after).
fn make_dirs(dirs: &[PathBuf]) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    for d in dirs {
        std::fs::DirBuilder::new().mode(0o700).create(d)?;
    }
    Ok(())
}

/// `path` and everything in it (links themselves, not what they lead to)
/// to `uid`:`gid`, the deepest first and `path` last: while the runner
/// walks it, the tree is still its own, so the user can't swap a folder
/// for a link the runner would then follow (to `/etc`).
fn chown_tree(path: &Path, uid: u32, gid: u32) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        for e in std::fs::read_dir(path)? {
            chown_tree(&e?.path(), uid, gid)?;
        }
    }
    std::os::unix::fs::lchown(path, Some(uid), Some(gid))
}

/// SIGKILL every process of session `sid` (the agent's, its steps', and
/// what they left running: anything but what called `setsid` again),
/// again while some are left (one may fork as the others die). Blocking.
fn kill_session(sid: i32) {
    for _ in 0..10 {
        let Ok(procs) = std::fs::read_dir("/proc") else { return };
        let mut found = false;
        for p in procs.flatten() {
            let Some(pid) = p.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
            if session_of(pid) == Some(sid) {
                found = true;
                // SAFETY: kill(2) only sends a signal
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        if !found {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The session of process `pid`, from `/proc/<pid>/stat`.
fn session_of(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // after the command's `)`: state, ppid, pgrp, session
    stat.rsplit_once(')')?.1.split_whitespace().nth(3)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_are_resolved_by_name_or_uid() {
        let root = JobUser::resolve("root").unwrap();
        assert_eq!((root.uid, root.gid), (0, 0));
        assert_eq!(JobUser::resolve("0").unwrap().name, "root");
        assert!(JobUser::resolve("no-such-user-forgust").is_err());
    }

    /// The runner reads the agent's out file only as a file of the job: a
    /// link there (to the runner's key) is refused.
    #[tokio::test]
    async fn the_out_file_is_never_read_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (secret, out_file) = (dir.path().join("runner.key"), dir.path().join("transfer.tar"));
        std::fs::write(&secret, "the runner's key").unwrap();
        std::os::unix::fs::symlink(&secret, &out_file).unwrap();
        let child = tokio::process::Command::new("true").spawn().unwrap();
        let place = ShellPlace { out_file: out_file.clone(), owner: None, child };
        let (tx, mut rx) = mpsc::channel(4);
        assert!(place.read_out(tx).await.is_err(), "read through a link");
        assert!(rx.recv().await.is_none());
        // the job's own file is read
        std::fs::remove_file(&out_file).unwrap();
        std::fs::write(&out_file, "a tar").unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        place.read_out(tx).await.unwrap();
        assert_eq!(rx.recv().await.unwrap().as_ref(), b"a tar");
    }

    /// A FIFO where the out file goes would hold the runner's read for
    /// ever: it's refused at once.
    #[test]
    fn the_out_file_is_never_a_fifo() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("transfer.tar");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: a path that outlives the call
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let (done, waited) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(open_jobs_file(&fifo, None).is_err()));
        assert!(waited.recv_timeout(Duration::from_secs(5)).expect("the open returned"), "a FIFO was opened");
    }

    /// At start, the jobs' directories a crash left are moved away to be
    /// removed; a `dir` holding anything else is refused, its files kept.
    #[test]
    fn only_jobs_directories_are_cleared() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("42")).unwrap();
        std::fs::create_dir(dir.path().join(".old-1-0")).unwrap();
        let old = leftovers(dir.path()).unwrap();
        assert_eq!(old.len(), 2);
        assert!(!dir.path().join("42").exists() && old.iter().all(|p| p.exists()));
        std::fs::write(dir.path().join("config.toml"), "url = …").unwrap();
        let e = leftovers(dir.path()).unwrap_err().to_string();
        assert!(e.contains("holds `config.toml`"), "{e}");
        assert!(dir.path().join("config.toml").exists());
    }

    #[test]
    fn a_process_session_is_read_from_proc() {
        // SAFETY: getsid(0) has no preconditions
        let mine = unsafe { libc::getsid(0) };
        assert_eq!(session_of(std::process::id() as i32), Some(mine));
        assert_eq!(session_of(i32::MAX), None);
    }
}
