//! A job's step agent, wherever it runs: the runner sends it its job and
//! reads what it says (logs, phases, its end), and does for it what it
//! can't do itself: restore and save caches and artifacts, fetch functions
//! and actions. What differs between executors (where the agent's out file
//! is, Docker actions, how the job is killed, what an end without the
//! agent's word means) is the executor's [`Place`].

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use bytes::Bytes;
use forgust_runner_protocol::agent::{AgentFrame, AgentJob, ContainerRun, Decoder, FetchKind, FromAgent, ToAgent};
use forgust_runner_protocol::job::{Job, Step, Transfer};
use forgust_runner_protocol::message::{FailureReason, Outcome, Phase};
use futures::StreamExt;
use futures::future::BoxFuture;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::executor::{Cancel, JobResult, Log};
use crate::functions::{Functions, JobPulls};
use crate::mirror::{Mirrors, Seed};
use crate::transfer::{JobRef, Outgoing, Transfers};
use forgust_runner_protocol::job::MAX_FUNCTIONS;

/// After a cancel, how long the agent has to run `when: always` steps.
pub(crate) const CANCEL_GRACE: Duration = Duration::from_secs(30);

/// A job that couldn't run, and why.
pub(crate) struct Failure {
    pub(crate) reason: FailureReason,
    pub(crate) message: String,
}

pub(crate) fn fail(reason: FailureReason, message: impl Into<String>) -> Failure {
    Failure { reason, message: message.into() }
}

pub(crate) fn system(e: impl std::fmt::Display) -> Failure {
    fail(FailureReason::RunnerSystemFailure, e.to_string())
}

/// What goes to the step agent's stdin, in order.
pub(crate) enum ToStdin {
    Line(ToAgent),
    /// A piece of a transfer's tar: a `Data` line, then the bytes.
    Data(Bytes),
    /// What a Docker action's container (by id) printed: an `Output` line, then the bytes.
    Output(u32, Bytes),
}

/// What the agent printed.
pub(crate) enum AgentOut {
    /// Its frames (logs, events, data).
    Stdout(Bytes),
    /// What it says when it can't frame it: the log's stderr.
    Stderr(Bytes),
}

/// The agent's output, until it ends (an error ends it too: why, for the
/// runner's own log).
pub(crate) type AgentOutput = Pin<Box<dyn futures::Stream<Item = Result<AgentOut, String>> + Send>>;

/// Write to the agent's stdin what comes on `rx`, until it closes (which
/// closes stdin) or the agent is gone.
async fn stdin_writer(mut input: impl tokio::io::AsyncWrite + Unpin, mut rx: mpsc::Receiver<ToStdin>) {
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

/// What a job's actions go by, shared with the tasks that serve them.
#[derive(Default)]
pub(crate) struct JobActions {
    /// `docker://` references pulled as written, and the image they were
    /// pulled at: the same for the rest of the job.
    pub(crate) pins: HashMap<String, String>,
    /// The commits of the actions fetched for the job: the only ones built.
    pub(crate) commits: HashSet<String>,
    /// Local actions' Dockerfiles built for the job, and their images.
    pub(crate) local: HashMap<String, String>,
}

pub(crate) type SharedActions = Arc<std::sync::Mutex<JobActions>>;

pub(crate) fn lock(state: &SharedActions) -> std::sync::MutexGuard<'_, JobActions> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// `work` (a job's run), bounded by its timeout: its result, a failure
/// said in the log.
pub(crate) async fn bounded(job: &Job, log: &Log, work: impl Future<Output = Result<JobResult, Failure>>) -> JobResult {
    let timeout = Duration::from_secs(job.timeout_secs.max(1));
    match tokio::time::timeout(timeout, work).await {
        Ok(Ok(r)) => r,
        Ok(Err(Failure { reason, message })) => {
            log.line(&format!("\x1b[31;1mERROR: {message}\x1b[0m"));
            JobResult::failed(reason, None)
        }
        Err(_) => {
            log.line(&format!("\x1b[31;1mERROR: the job timed out after {}\x1b[0m", human(timeout)));
            JobResult::failed(FailureReason::JobExecutionTimeout, None)
        }
    }
}

fn human(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 3600, s % 3600 / 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

/// The agent's job, as every executor gives it: its `workspace`, and
/// whether the runner's copy of the repository is in it. The rest is the
/// executor's (who runs the steps, its Node, its folders).
pub(crate) fn agent_job(job: &Job, workspace: String, seeded: bool) -> AgentJob {
    AgentJob {
        workspace,
        env: job.env.clone(),
        runtime_env: job.runtime_env.clone(),
        token: job.token.clone(),
        user: None,
        steps: job.steps.clone(),
        outputs: job.outputs.clone(),
        needs: job.needs.clone(),
        node: None,
        github_dir: None,
        seeded,
        out_dir: None,
    }
}

/// The runner's copy of the repository didn't go into the job: it fetches.
pub(crate) fn seed_missed(log: &Log, e: impl std::fmt::Display) {
    log.line(&format!("\x1b[33;1mThe runner's copy of the repository didn't go into the job: {e}\x1b[0m"));
}

/// Where a job's agent runs, as far as the session needs to know.
pub(crate) trait Place: Send {
    /// The agent's out file (a packed transfer), in chunks to `tx`.
    fn read_out(&self, tx: mpsc::Sender<Bytes>) -> BoxFuture<'static, Result<()>>;

    /// The agent asks for a Docker action's container: started (its task
    /// tells the agent when it ends), or refused (`ContainerEnded` without
    /// an exit code, why in the step's log).
    fn container(
        &mut self,
        run: ContainerRun,
        pulls: &mut JobPulls,
        actions: &SharedActions,
        to_agent: &mpsc::Sender<ToStdin>,
        log: &Log,
    ) -> impl Future<Output = ()> + Send;

    /// The agent asks to stop the container `id` (its executor's
    /// [`Place::container`] started it).
    fn stop_container(&mut self, _id: u32) {}

    /// The job didn't stop within its grace after a cancel (an executor
    /// that kills what's left at the job's end anyway needs nothing more).
    fn kill(&self) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// The agent ended without its word: what is known of why.
    fn ended(&mut self) -> impl Future<Output = Failure> + Send;
}

/// What every executor's jobs share on this host: one of each per runner,
/// whatever its executors (their locks and limits are the host's).
#[derive(Clone)]
pub struct Shared {
    pub(crate) transfers: Arc<Transfers>,
    pub(crate) functions: Arc<Functions>,
    pub(crate) mirrors: Option<Arc<Mirrors>>,
}

impl Shared {
    /// The caches, functions, actions and git mirrors in `[cache] dir`,
    /// the runner's alone: no job on this host (a shell one) reads another
    /// project's caches or mirrors.
    pub fn new(cfg: &crate::config::Config) -> Result<Self> {
        use anyhow::Context as _;
        use std::os::unix::fs::PermissionsExt;
        let dir = cfg.cache.dir();
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("making {} private", dir.display()))?;
        Ok(Self {
            transfers: Arc::new(Transfers::new(cfg).context("preparing the cache directory")?),
            functions: Arc::new(Functions::new(cfg).context("preparing the functions' directory")?),
            mirrors: Mirrors::new(cfg).context("preparing the git mirrors' directory")?,
        })
    }

    /// The commit of the job's first checkout, from the runner's mirror.
    pub(crate) async fn seed(&self, job: &Job, log: &Log) -> Option<Seed> {
        let mirrors = self.mirrors.as_ref()?;
        let c = job.steps.iter().find_map(|s| match &s.kind {
            forgust_runner_protocol::job::StepKind::Checkout(c) => Some(c),
            _ => None,
        })?;
        mirrors.seed(c, &job.token, log).await
    }

    /// Send `start` to the agent (its stdin `input`, its `output`), then
    /// serve it until it says it's done, or ends.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run(
        &self,
        job: &Job,
        start: AgentJob,
        mut output: AgentOutput,
        input: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
        place: &mut impl Place,
        log: &Log,
        cancel: &mut Cancel,
    ) -> Result<JobResult, Failure> {
        let (to_agent, stdin_rx) = mpsc::channel::<ToStdin>(8);
        let writer = tokio::spawn(stdin_writer(input, stdin_rx));
        to_agent
            .send(ToStdin::Line(ToAgent::Start(Box::new(start))))
            .await
            .map_err(|_| system("the step agent went away before its job"))?;

        let job_ref = JobRef { id: job.id, project_id: job.project.id, token: job.token.clone() };
        // an outgoing transfer: its step, and where its tar goes, opened when
        // the tar comes (data frames, or the agent's file once packed)
        let mut outgoing: Option<(Step, Option<Outgoing>)> = None;
        let mut transfers: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        let mut pulls = JobPulls::default();
        let mut decoder = Decoder::default();
        let mut canceled_at: Option<tokio::time::Instant> = None;
        let mut done: Option<FromAgent> = None;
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
                    Some(Ok(AgentOut::Stdout(message))) => {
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
                                            // the agent's file: read out first
                                            let read = in_file.then(|| place.read_out(out.sender()));
                                            transfers.push(self.save(&job_ref, step, out, read, files, bytes, to_agent.clone(), log.clone()));
                                        }
                                        // nothing to keep: the step fails (an artifact) or warns (a cache)
                                        _ => {
                                            let _ = to_agent.send(ToStdin::Line(ToAgent::TransferDone { ok: false, matched_key: None })).await;
                                        }
                                    }
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::Unchanged { id }))) => {
                                    if let Some((step, _)) = outgoing.take().filter(|(step, _)| step.id == id) {
                                        transfers.push(self.unchanged(&job_ref, step, to_agent.clone(), log.clone()));
                                    }
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::Fetch { reference, digest, kind }))) => {
                                    let want = (reference, digest, kind);
                                    let fetched = job_actions.clone();
                                    transfers.push(self.fetch(job, &job_ref, &mut pulls, want, fetched, to_agent.clone(), log.clone()));
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::Container(run)))) => {
                                    place.container(*run, &mut pulls, &job_actions, &to_agent, log).await;
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::StopContainer { id }))) => place.stop_container(id),
                                // a transfer the agent couldn't pack: what it sent is dropped
                                Ok(Some(AgentFrame::Event(FromAgent::StepEnded { .. }))) => outgoing = None,
                                Ok(Some(AgentFrame::Event(d @ FromAgent::Done { .. }))) => done = Some(d),
                                Ok(None) => break,
                                Err(e) => return Err(system(format!("the step agent sent something unreadable: {e}"))),
                            }
                        }
                    }
                    Some(Ok(AgentOut::Stderr(message))) => {
                        warn!(job = %job.id, "agent: {}", String::from_utf8_lossy(&message).trim_end());
                        log.write_stderr(message.to_vec());
                    }
                    Some(Err(e)) => {
                        debug!(job = %job.id, error = %e, "the agent's output ended");
                        break;
                    }
                    None => break,
                },
                () = cancel.cancelled(), if canceled_at.is_none() => {
                    canceled_at = Some(tokio::time::Instant::now());
                    for t in &transfers {
                        t.abort();
                    }
                    // the agent may be gone already: the output's end says so
                    let _ = to_agent.send(ToStdin::Line(ToAgent::Cancel)).await;
                }
                () = grace_over => {
                    log.line("\x1b[33;1mThe job didn't stop in time after its cancel: killed\x1b[0m");
                    place.kill().await;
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
            _ if canceled_at.is_some() => Ok(JobResult::canceled()),
            _ => Err(place.ended().await),
        }
    }

    /// An incoming transfer: its tar to the agent, then the verdict.
    fn restore(&self, job: &JobRef, step: Step, to_agent: mpsc::Sender<ToStdin>, log: Log) -> tokio::task::JoinHandle<()> {
        let (transfers, job) = (self.transfers.clone(), job.clone());
        tokio::spawn(async move {
            let (tx, mut chunks) = mpsc::channel::<Bytes>(4);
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
        pulls: &mut JobPulls,
        (reference, digest, kind): (String, Option<String>, FetchKind),
        fetched: SharedActions,
        to_agent: mpsc::Sender<ToStdin>,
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
                let (tx, mut pieces) = mpsc::channel::<Bytes>(4);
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

    /// A cache this host has already, shared if need be; then the verdict.
    fn unchanged(&self, job: &JobRef, step: Step, to_agent: mpsc::Sender<ToStdin>, log: Log) -> tokio::task::JoinHandle<()> {
        let (transfers, job) = (self.transfers.clone(), job.clone());
        tokio::spawn(async move {
            transfers.unchanged(&job, &step, &log).await;
            let _ = to_agent.send(ToStdin::Line(ToAgent::TransferDone { ok: true, matched_key: None })).await;
        })
    }

    /// An outgoing transfer's tar, kept or uploaded; then the verdict.
    /// `read`: what reads the agent's out file into it, else it came as
    /// data frames.
    #[allow(clippy::too_many_arguments)]
    fn save(
        &self,
        job: &JobRef,
        step: Step,
        out: Outgoing,
        read: Option<BoxFuture<'static, Result<()>>>,
        files: u64,
        bytes: u64,
        to_agent: mpsc::Sender<ToStdin>,
        log: Log,
    ) -> tokio::task::JoinHandle<()> {
        let (transfers, job) = (self.transfers.clone(), job.clone());
        tokio::spawn(async move {
            let read = match read {
                None => Ok(()),
                Some(r) => r.await,
            };
            let ok = match read {
                Ok(()) => transfers.save(&job, &step, out, files, bytes, &log).await,
                Err(e) => {
                    log.line(&format!("\x1b[31;1mThe step's files were not read out of the job: {e:#}\x1b[0m"));
                    drop(out);
                    // only artifacts fail the job, as a broken stream would
                    !matches!(step.kind, forgust_runner_protocol::job::StepKind::UploadArtifacts(_))
                }
            };
            let _ = to_agent.send(ToStdin::Line(ToAgent::TransferDone { ok, matched_key: None })).await;
        })
    }
}

/// Why the job may not use `reference` (a function, or a `docker://`
/// image; `source`, its name as `ci.action_sources` reads it, when the
/// runner checks that), if it may not.
pub(crate) fn refused(job: &Job, pulls: &mut JobPulls, reference: &str, source: Option<&str>, what: &str) -> Option<String> {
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
