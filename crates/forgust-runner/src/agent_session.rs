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
use forgust_runner_protocol::job::{Job, Step, StepKind, Transfer};
use forgust_runner_protocol::message::{CacheUsage, DiskUse, FailureReason, Outcome, Phase};
use futures::StreamExt;
use futures::future::BoxFuture;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::executor::{Cancel, JobResult, Log};
use crate::functions::{Functions, JobPulls};
use crate::host::Host;
use crate::mirror::{Mirrors, Seed};
use crate::transfer::{JobRef, Outgoing, Transfers, Turn};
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
        checkout_helper: false,
        out_dir: Some(forgust_runner_protocol::agent::OUT_DIR.into()),
    }
}

/// Whether an image's user is root, by any of its names.
pub(crate) fn is_root(user: &str) -> bool {
    matches!(user, "" | "root" | "0" | "0:0" | "root:root")
}

/// The runner's copy of the repository didn't go into the job: it fetches.
pub(crate) fn seed_missed(log: &Log, e: impl std::fmt::Display) {
    log.line(&format!("\x1b[33;1mThe runner's copy of the repository didn't go into the job: {e}\x1b[0m"));
}

/// Where a job's agent runs, as far as the session needs to know.
pub(crate) trait Place: Send {
    /// The agent's out file (a packed transfer), in chunks to `tx`.
    /// Not asked for where it has none ([`AgentJob::out_dir`]).
    fn read_out(&self, _tx: mpsc::Sender<Bytes>) -> BoxFuture<'static, Result<()>> {
        Box::pin(async { anyhow::bail!("the agent has no out file here") })
    }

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

    /// The job ended as `result`, which goes out: its caches may still be
    /// saved.
    fn finished(&self, result: &JobResult, log: &Log) {
        log.finished(result.clone());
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
    pub(crate) host: Arc<Host>,
    /// The repository of the one job `exec` runs, made before it.
    pub(crate) local: Arc<std::sync::Mutex<Option<Seed>>>,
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
            host: Host::watch(vec![(DiskUse::Caches, dir)]),
            local: Default::default(),
        })
    }

    /// What this host keeps for its jobs.
    pub(crate) fn cache_usage(&self) -> CacheUsage {
        CacheUsage { mirrors: self.mirrors.as_ref().and_then(|m| m.usage()), ..self.transfers.usage() }
    }

    /// The commit of the job's first checkout, from the runner's mirror, or
    /// the one `exec` made.
    pub(crate) async fn seed(&self, job: &Job, log: &Log) -> Option<Seed> {
        if let Some(local) = self.local.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Some(local);
        }
        let mirrors = self.mirrors.as_ref()?;
        let c = job.steps.iter().find_map(|s| match &s.kind {
            StepKind::Checkout(c) => Some(c),
            _ => None,
        })?;
        mirrors.seed(c, &job.token, log).await
    }

    /// Send `start` to the agent (its stdin `input`, its `output`), then
    /// serve it until it says it's done, or ends.
    #[expect(clippy::too_many_arguments)]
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
        let mut done: Option<JobResult> = None;
        // the turns of the caches still to save after the job's result, by step
        let mut saving: HashMap<String, Turn> = HashMap::new();
        let job_actions = SharedActions::default();
        'session: loop {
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
                                            let turn = saving.remove(&step.id);
                                            transfers.push(self.save(&job_ref, step, out, read, turn, files, bytes, to_agent.clone(), log.clone()));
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
                                Ok(Some(AgentFrame::Event(FromAgent::StepEnded { id, .. }))) => {
                                    outgoing = None;
                                    saving.remove(&id);
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::Done { outcome, failure_reason, exit_code, outputs, saves }))) => {
                                    let result = match outcome {
                                        Outcome::Success => JobResult { outputs, ..JobResult::success() },
                                        Outcome::Canceled => JobResult::canceled(),
                                        Outcome::Failed => JobResult {
                                            outputs,
                                            ..JobResult::failed(failure_reason.unwrap_or(FailureReason::ScriptFailure), exit_code)
                                        },
                                    };
                                    let saves = saves.into_iter().filter_map(|id| {
                                        let step = job.steps.iter().find(|s| s.id == id)?;
                                        if let StepKind::SaveCache(c) = &step.kind { Some((id, c.key.clone())) } else { None }
                                    });
                                    let (ids, keys): (Vec<_>, Vec<_>) = saves.unzip();
                                    // before the result goes out: a job that follows and restores one waits for it
                                    saving = ids.into_iter().zip(self.transfers.saving(job.project.id, keys.into_iter())).collect();
                                    place.finished(&result, log);
                                    done = Some(result);
                                }
                                Ok(Some(AgentFrame::Event(FromAgent::Saved))) => break 'session,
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
                    if done.is_some() {
                        // its result is out: only its caches are given up
                        break;
                    }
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
        }
        for t in &transfers {
            t.abort();
        }
        drop(to_agent);
        let _ = tokio::time::timeout(Duration::from_secs(5), writer).await;
        match done {
            Some(result) => Ok(result),
            None if canceled_at.is_some() => Ok(JobResult::canceled()),
            None => Err(place.ended().await),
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
    #[expect(clippy::too_many_arguments)]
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
        let own_registry = job.own_registry.clone();
        tokio::spawn(async move {
            let sent: Result<String, String> = async {
                if let Some(why) = refused {
                    return Err(why);
                }
                let (pinned, dir, downloaded) = match kind {
                    FetchKind::Oci => {
                        let (pinned, dir, downloaded) = functions
                            .get(&reference, digest.as_deref(), &credentials, own_registry.as_deref(), &log)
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
    /// data frames. `turn`: the one a cache already has.
    #[expect(clippy::too_many_arguments)]
    fn save(
        &self,
        job: &JobRef,
        step: Step,
        out: Outgoing,
        read: Option<BoxFuture<'static, Result<()>>>,
        turn: Option<Turn>,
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
                Ok(()) => transfers.save(&job, &step, out, turn, files, bytes, &log).await,
                Err(e) => {
                    log.line(&format!("\x1b[31;1mThe step's files were not read out of the job: {e:#}\x1b[0m"));
                    drop(out);
                    // only artifacts fail the job, as a broken stream would
                    !matches!(step.kind, StepKind::UploadArtifacts(_))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::JobEvent;
    use forgust_runner_protocol::agent::encode_event;
    use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream};
    use tokio::sync::watch;

    struct Nowhere;

    impl Place for Nowhere {
        fn read_out(&self, _: mpsc::Sender<Bytes>) -> BoxFuture<'static, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        async fn container(&mut self, _: ContainerRun, _: &mut JobPulls, _: &SharedActions, _: &mpsc::Sender<ToStdin>, _: &Log) {}

        async fn ended(&mut self) -> Failure {
            system("the agent is gone")
        }
    }

    /// A job's session, its agent played by the test.
    struct Session {
        shared: Shared,
        says: mpsc::UnboundedSender<Vec<u8>>,
        hears: tokio::io::Lines<BufReader<DuplexStream>>,
        cancel: watch::Sender<bool>,
        events: mpsc::UnboundedReceiver<JobEvent>,
        run: tokio::task::JoinHandle<Result<JobResult, Failure>>,
        _dir: tempfile::TempDir,
    }

    impl Session {
        /// Of a job that saves a cache under each of `keys`, in steps named
        /// `0`, `1`….
        fn start(keys: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let cfg = format!(
                "url = \"http://127.0.0.1:1\"\nrunner_id = 1\nkey_file = \"k\"\nname = \"r\"\n[cache]\nshared = false\ndir = {:?}\n",
                dir.path().join("cache")
            );
            let shared = Shared::new(&toml::from_str(&cfg).unwrap()).unwrap();
            let step = |(i, key): (usize, &&str)| serde_json::json!({ "id": i.to_string(), "name": "save", "kind": "save_cache", "key": key, "files": { "paths": ["deps"] } });
            let job: Job = serde_json::from_value(serde_json::json!({
                "id": 1, "name": "j", "pipeline_id": 1, "token": "t", "timeout_secs": 60,
                "project": { "id": 7, "path": "a/b" },
                "steps": keys.iter().enumerate().map(step).collect::<Vec<_>>(),
            }))
            .unwrap();
            let (says, output) = mpsc::unbounded_channel::<Vec<u8>>();
            let output = futures::stream::unfold(output, |mut o| async { o.recv().await.map(|b| (Ok(AgentOut::Stdout(b.into())), o)) });
            let (input, hears) = tokio::io::duplex(1 << 20);
            let (cancel, canceled) = watch::channel(false);
            let (tx, events) = mpsc::unbounded_channel();
            let session = shared.clone();
            let run = tokio::spawn(async move {
                let (log, mut cancel) = (Log::new(job.id, tx), Cancel(canceled));
                let start = agent_job(&job, "/w".into(), false);
                session.run(&job, start, Box::pin(output), input, &mut Nowhere, &log, &mut cancel).await
            });
            Self { shared, says, hears: BufReader::new(hears).lines(), cancel, events, run, _dir: dir }
        }

        fn say(&self, e: FromAgent) {
            self.says.send(encode_event(&e)).unwrap();
        }

        /// The agent saves the cache of step `id`: once the runner kept it.
        async fn save(&mut self, id: &str) {
            self.say(FromAgent::StepStarted { id: id.into() });
            self.say(FromAgent::Packed { id: id.into(), files: 1, bytes: 1, in_file: false });
            while !self.hears.next_line().await.unwrap().unwrap().contains("transfer_done") {}
            self.say(FromAgent::StepEnded { id: id.into(), outcome: Outcome::Success, exit_code: None });
        }

        /// The agent says the job ended, and saves the caches of `saves` next.
        async fn done(&mut self, saves: &[&str]) {
            let saves = saves.iter().map(|s| s.to_string()).collect();
            self.say(FromAgent::Done {
                outcome: Outcome::Success,
                failure_reason: None,
                exit_code: None,
                outputs: Default::default(),
                saves,
            });
            while !matches!(self.events.recv().await, Some(JobEvent::Done(..))) {}
        }
    }

    async fn soon<T>(what: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), what).await.expect("it hangs")
    }

    #[tokio::test]
    async fn a_job_saves_two_caches_of_one_key_after_its_result() {
        let mut s = Session::start(&["deps", "deps"]);
        soon(s.done(&["0", "1"])).await;
        soon(s.save("0")).await;
        soon(s.save("1")).await;
        s.say(FromAgent::Saved);
        assert_eq!(soon(s.run).await.unwrap().ok(), Some(JobResult::success()));
    }

    /// Also a save in the middle of a job: an older cache never replaces it.
    #[tokio::test]
    async fn a_save_takes_its_turn_after_an_earlier_jobs() {
        let mut s = Session::start(&["deps"]);
        let earlier = s.shared.transfers.saving(7, ["deps".to_owned()].into_iter());
        let mut save = Box::pin(s.save("0"));
        assert!(tokio::time::timeout(Duration::from_millis(100), &mut save).await.is_err());
        drop(earlier);
        soon(save).await;
    }

    #[tokio::test]
    async fn stopping_the_runner_gives_up_the_caches_not_the_result() {
        let mut s = Session::start(&["deps"]);
        soon(s.done(&["0"])).await;
        s.cancel.send(true).unwrap();
        assert_eq!(soon(s.run).await.unwrap().ok(), Some(JobResult::success()));
    }
}
