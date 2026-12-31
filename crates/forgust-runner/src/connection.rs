//! The connection to the server: one WebSocket, the handshake,
//! heartbeats, and a reconnect with backoff whenever it drops. Jobs the
//! server assigns go to the [`Executor`]; their logs go back as binary
//! frames, their results as `Finished`. Jobs keep running while the
//! connection is down, and are resumed when it is back.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use forgust_runner_protocol::auth::{NONCE_LEN, normalize_url};
use forgust_runner_protocol::job::JobId;
use forgust_runner_protocol::message::{
    ExecutorInfo, ExecutorKind, FailureReason, Finished, Hello, HostUsage, Platform, RefuseReason, ResumeAction, ResumeJob, Welcome,
};
use forgust_runner_protocol::{CONNECT_PATH, PROTOCOL_VERSION, RunnerMsg, ServerMsg, frame};
use futures::future::FusedFuture;
use futures::{FutureExt as _, SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, error, info, warn};

use tokio::sync::{mpsc, watch};

use crate::config::Config;
use crate::executor::{Cancel, Executor, JobEvent, JobResult, Log};
use crate::key::RunnerKey;

/// How long the server may take to answer each handshake step.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// Largest piece of log in one frame.
const FRAME_MAX: usize = 64 * 1024;
/// How long log output waits to go out with what follows it: one frame (and
/// one write on the server) for a burst of lines rather than one each.
const LOG_BATCH: Duration = Duration::from_millis(200);

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("refused by the server ({reason:?}): {message}")]
    Refused { reason: RefuseReason, message: String },
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

enum End {
    /// The server closed the connection: reconnect.
    Closed,
    /// The server asked the runner to stop taking jobs.
    Drained,
}

/// Connect, and reconnect, until `shutdown` resolves, the server drains this
/// runner, or the server refuses it for good. Without an executor every job
/// is rejected.
pub async fn run(cfg: Config, shutdown: impl Future<Output = ()>) -> Result<()> {
    run_with(cfg, None, shutdown).await
}

/// [`run`], with the executor that runs the jobs.
pub async fn run_with(cfg: Config, executor: Option<Arc<dyn Executor>>, shutdown: impl Future<Output = ()>) -> Result<()> {
    run_until(cfg, executor.into_iter().collect(), std::future::pending(), shutdown).await
}

/// [`run_with`], drained when `drain` resolves: no more jobs, and the process
/// ends once those running have finished and been reported (`shutdown` still
/// stops them at once).
/// A job without an image goes to the host executor, the others to the
/// first that runs images.
pub async fn run_until(
    cfg: Config,
    executors: Vec<Arc<dyn Executor>>,
    drain: impl Future<Output = ()>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let key = RunnerKey::load(&cfg.key_file)?;
    crate::tls::check_url(&cfg.url)?;
    let url = ws_url(&cfg.url)?;
    crate::tls::connector(&cfg)?;
    let (tx, events) = mpsc::unbounded_channel();
    let mut jobs = Jobs { executors, running: HashMap::new(), holding: HashMap::new(), tx, events, draining: false };
    let drain = drain.fuse();
    tokio::pin!(drain);
    let result = connect_loop(&cfg, &key, &url, &mut jobs, &mut drain, shutdown).await;
    stop_jobs(&mut jobs).await;
    futures::future::join_all(jobs.executors.iter().map(|e| e.shutdown())).await;
    result
}

/// Stopping: jobs still running are canceled, and given the time to clean
/// up (containers, networks, volumes) before the process exits.
async fn stop_jobs(jobs: &mut Jobs) {
    let mut left: HashSet<JobId> = jobs.holding.keys().copied().collect();
    if left.is_empty() {
        return;
    }
    // also one whose result is out already: its caches may take longer than the grace
    for h in jobs.holding.values() {
        let _ = h.cancel.send(true);
    }
    let grace = jobs.executors.iter().map(|e| e.stop_grace()).max().unwrap_or(Duration::ZERO);
    info!(jobs = left.len(), "stopping: waiting up to {}s for the jobs to end and clean up", grace.as_secs());
    let events = &mut jobs.events;
    let done = async {
        while !left.is_empty() {
            match events.recv().await {
                Some(JobEvent::Freed(job, _)) => {
                    left.remove(&job);
                }
                Some(_) => {}
                None => break,
            }
        }
    };
    if tokio::time::timeout(grace, done).await.is_err() {
        let left: Vec<String> = left.iter().map(ToString::to_string).collect();
        warn!("stopping before jobs {} ended and were cleaned up: what they left behind may remain", left.join(", "));
    }
}

/// Jobs this runner process runs; they outlive connections.
struct Jobs {
    executors: Vec<Arc<dyn Executor>>,
    running: HashMap<JobId, Running>,
    /// Jobs accepted whose `run` hasn't resolved yet (one may be reported and
    /// still removing its environment).
    holding: HashMap<JobId, Holding>,
    tx: mpsc::UnboundedSender<JobEvent>,
    events: mpsc::UnboundedReceiver<JobEvent>,
    /// The server asked for no more jobs: stop once these are done.
    draining: bool,
}

struct Holding {
    /// Kept as long as its `run`: once dropped, it cancels too.
    cancel: watch::Sender<bool>,
    /// The index of its executor.
    executor: usize,
    /// Whether it still has its slot: until its `run` resolves, unless the
    /// executor gave it back before ([`Log::slot_free`]).
    slot: bool,
}

struct Running {
    cancel: watch::Sender<bool>,
    log: Backlog,
    result: Option<JobResult>,
    /// Its phases and transfer reports, all sent again once the job is
    /// resumed (one sent as the connection dropped may never have arrived; the
    /// server keeps each once).
    reports: Vec<RunnerMsg>,
    /// How many of them went to the server on this connection.
    reports_sent: usize,
    /// The server gave up on it: stopping, and kept until it has cleaned up,
    /// so that the same job sent again can't run beside it. Nothing more
    /// about it goes to the server.
    abandoned: bool,
}

/// A job's log, less what the server said it stored: the rest is sent again
/// from the server's offset after a reconnect. Offsets are the whole log's.
#[derive(Default)]
struct Backlog {
    kept: Vec<u8>,
    /// Where `kept` starts.
    start: u64,
    /// How far the log went to the server on this connection.
    sent: u64,
}

impl Backlog {
    fn push(&mut self, data: &[u8]) {
        self.kept.extend_from_slice(data);
    }

    /// The length of the whole log so far.
    fn end(&self) -> u64 {
        self.start + self.kept.len() as u64
    }

    fn unsent(&self) -> &[u8] {
        &self.kept[(self.sent - self.start) as usize..]
    }

    /// The server has stored the log up to `offset`: that much is forgotten.
    fn stored(&mut self, offset: u64) {
        let offset = offset.clamp(self.start, self.end());
        self.kept.drain(..(offset - self.start) as usize);
        self.kept.shrink_to(FRAME_MAX);
        self.start = offset;
        self.sent = self.sent.max(offset);
    }

    /// After a reconnect: the server has the log up to `offset`, and gets the rest again.
    fn resume(&mut self, offset: u64) {
        self.stored(offset);
        self.sent = self.start;
    }
}

impl Running {
    /// Stop it for good.
    fn abandon(&mut self) {
        self.abandoned = true;
        let _ = self.cancel.send(true);
    }
}

impl Jobs {
    /// A job ended: an abandoned one is forgotten (its slot is free again),
    /// any other one waits to be reported. Whether it is to be reported.
    fn ended(&mut self, job: JobId, result: JobResult) -> bool {
        match self.running.get_mut(&job) {
            Some(r) if r.abandoned => {
                self.running.remove(&job);
                false
            }
            Some(r) => {
                r.result = Some(result);
                true
            }
            None => false,
        }
    }

    /// Nothing to report, nothing left to remove: a draining runner may stop.
    fn idle(&self) -> bool {
        self.running.is_empty() && self.holding.is_empty()
    }

    /// A job's `run` resolved: its result, if it didn't come before; whether
    /// it is to be reported now.
    fn freed(&mut self, job: JobId, result: JobResult) -> bool {
        self.holding.remove(&job);
        self.running.get(&job).is_some_and(|r| r.result.is_none()) && self.ended(job, result)
    }

    fn executors(&self) -> Vec<ExecutorInfo> {
        let info = |(i, e): (usize, &Arc<dyn Executor>)| ExecutorInfo {
            kind: e.kind(),
            slots_total: e.slots(),
            slots_free: self.free(i),
            limits: Some(e.limits()),
        };
        self.executors.iter().enumerate().map(info).collect()
    }

    fn host_usage(&self) -> Option<HostUsage> {
        self.executors.iter().find_map(|e| e.host_usage())
    }

    /// The executor for `job` (its index): the host one for a job without
    /// an image, else the first that runs images.
    fn executor_for(&self, job: &forgust_runner_protocol::job::Job) -> Option<usize> {
        self.executors.iter().position(|e| e.kind().runs_images() == job.image.is_some())
    }

    /// The free slots of executor `i`.
    fn free(&self, i: usize) -> u32 {
        // a finished job waiting for `Recorded` holds no slot, nor one with
        // only files left to remove or send; but no more than a slot's worth
        // each of those: past that, jobs would end faster than they are
        // cleaned up after, and fill the disk
        let held = self.holding.values().filter(|h| h.executor == i);
        let (with_slot, all) = held.fold((0, 0), |(s, n): (u32, u32), h| (s + u32::from(h.slot), n + 1));
        let slots = self.executors[i].slots();
        if self.draining { 0 } else { slots.saturating_sub(with_slot).min((2 * slots).saturating_sub(all)) }
    }

    /// The executor of `job` gave its slot back.
    fn slot_free(&mut self, job: JobId) {
        if let Some(h) = self.holding.get_mut(&job) {
            h.slot = false;
        }
    }

    /// A job event while the server can't be told: kept for later.
    fn apply(&mut self, ev: JobEvent) {
        match ev {
            JobEvent::Log(job, data) => {
                if let Some(r) = self.running.get_mut(&job) {
                    r.log.push(&data);
                }
            }
            JobEvent::Phase(job, phase, at_unix_ms) => {
                if let Some(r) = self.running.get_mut(&job) {
                    r.reports.push(RunnerMsg::Phase { job, phase, at_unix_ms });
                }
            }
            JobEvent::Transfer(job, report) => {
                if let Some(r) = self.running.get_mut(&job) {
                    r.reports.push(RunnerMsg::Transfer { job, report });
                }
            }
            JobEvent::Pinned(job, reference, digest) => {
                if let Some(r) = self.running.get_mut(&job) {
                    r.reports.push(RunnerMsg::ActionPinned { job, reference, digest });
                }
            }
            JobEvent::Done(job, result) => {
                self.ended(job, result);
            }
            JobEvent::SlotFree(job) => self.slot_free(job),
            JobEvent::Freed(job, result) => {
                self.freed(job, result);
            }
        }
    }
}

async fn connect_loop(
    cfg: &Config,
    key: &RunnerKey,
    url: &str,
    jobs: &mut Jobs,
    drain: &mut (impl FusedFuture<Output = ()> + Unpin),
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    tokio::pin!(shutdown);
    let mut delay = BACKOFF_MIN;
    loop {
        let mut welcomed = false;
        let result = tokio::select! {
            r = session(cfg, key, url, &mut welcomed, jobs, drain) => r,
            () = &mut shutdown => {
                info!("stopping");
                return Ok(());
            }
        };
        if welcomed {
            delay = BACKOFF_MIN;
        }
        match result {
            Ok(End::Drained) => {
                info!("drained: stopping");
                return Ok(());
            }
            Ok(End::Closed) => info!("connection closed by the server"),
            Err(SessionError::Refused { reason, message }) if reason.is_permanent() => {
                anyhow::bail!("refused by the server ({reason:?}): {message}");
            }
            Err(e) => warn!("connection lost: {e:#}"),
        }
        let wait = jitter(delay);
        info!("reconnecting in {:.1}s", wait.as_secs_f32());
        let sleep = tokio::time::sleep(wait);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => break,
                () = &mut *drain, if !jobs.draining => {
                    // the jobs still running are reported after the reconnect
                    jobs.draining = true;
                    info!(jobs = jobs.running.len(), "no more jobs: stopping once those running are done");
                }
                // a job may end or free its slot meanwhile: a draining runner
                // with nothing left stops without waiting for the server
                Some(ev) = jobs.events.recv() => jobs.apply(ev),
                () = &mut shutdown => {
                    info!("stopping");
                    return Ok(());
                }
            }
            if jobs.draining && jobs.idle() {
                info!("drained: stopping");
                return Ok(());
            }
        }
        delay = (delay * 2).min(BACKOFF_MAX);
    }
}

async fn session(
    cfg: &Config,
    key: &RunnerKey,
    url: &str,
    welcomed: &mut bool,
    jobs: &mut Jobs,
    drain: &mut (impl FusedFuture<Output = ()> + Unpin),
) -> Result<End, SessionError> {
    // no Nagle: a small message (a job's end, what a step just printed)
    // doesn't wait for the acknowledgement of the one before
    let tls = crate::tls::connector(cfg)?;
    let connect = tokio_tungstenite::connect_async_tls_with_config(url, None, true, tls);
    let (ws, _) = tokio::time::timeout(HANDSHAKE_TIMEOUT, connect)
        .await
        .map_err(|_| SessionError::Protocol(format!("no answer from {url}")))?
        .with_context(|| format!("connecting to {url}"))?;
    let (mut tx, mut rx) = ws.split();
    let send = |m: RunnerMsg| Message::text(serde_json::to_string(&m).expect("messages serialize"));

    // what happened while disconnected counts before saying where we are
    while let Ok(ev) = jobs.events.try_recv() {
        jobs.apply(ev);
    }
    tx.send(send(RunnerMsg::Hello(hello(cfg, jobs)))).await.context("sending hello")?;
    let nonce = match recv(&mut rx).await? {
        ServerMsg::Challenge { nonce } => {
            hex::decode(&nonce).ok().filter(|n| n.len() == NONCE_LEN).ok_or_else(|| SessionError::Protocol("malformed challenge".into()))?
        }
        other => return Err(unexpected(other)),
    };
    let signature = key.sign(&cfg.url, cfg.runner_id, &nonce)?;
    let upgrade = key.upgrade(&cfg.url, cfg.runner_id, &nonce);
    tx.send(send(RunnerMsg::Authenticate { signature, upgrade })).await.context("sending the signature")?;
    let welcome: Welcome = match recv(&mut rx).await? {
        ServerMsg::Welcome(w) => w,
        other => return Err(unexpected(other)),
    };
    *welcomed = true;
    info!(runner_id = welcome.runner_id, server = %welcome.server_version, "connected to {}", cfg.url);

    let mut heartbeat = tokio::time::interval(Duration::from_secs(welcome.heartbeat_secs.max(1).into()));
    let mut log_batch = tokio::time::interval(LOG_BATCH);
    log_batch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await;
    // jobs from before: where does the server stand on them? Until it
    // answers, their events are kept. Jobs it assigns meanwhile (it may
    // dispatch before it answers) are this connection's: never part of that.
    let mut resuming: HashSet<JobId> = jobs.running.iter().filter(|(_, r)| !r.abandoned).map(|(job, _)| *job).collect();
    if !resuming.is_empty() {
        let resume = jobs
            .running
            .iter()
            .filter(|(job, _)| resuming.contains(*job))
            .map(|(job, r)| ResumeJob { job: *job, log_offset: r.log.end(), finished: r.result.is_some() })
            .collect();
        tx.send(send(RunnerMsg::Resume { jobs: resume })).await.context("resuming jobs")?;
    }
    if jobs.draining && jobs.idle() {
        return Ok(End::Drained);
    }
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                let cache = jobs.executors.iter().find_map(|e| e.cache_usage());
                tx.send(send(RunnerMsg::Heartbeat { cache, host: jobs.host_usage() })).await.context("sending a heartbeat")?;
            }
            () = &mut *drain, if !jobs.draining => {
                jobs.draining = true;
                if jobs.idle() {
                    return Ok(End::Drained);
                }
                info!(jobs = jobs.running.len(), "no more jobs: stopping once those running are done");
                // no free slot from now on (until resumed, the server hears it then)
                if resuming.is_empty() {
                    tx.send(send(RunnerMsg::Capacity { executors: jobs.executors() })).await.context("sending capacity")?;
                }
            }
            _ = log_batch.tick() => {
                for (job, r) in jobs.running.iter_mut().filter(|(job, r)| !r.abandoned && !resuming.contains(*job)) {
                    flush(&mut tx, *job, r).await?;
                }
            }
            Some(ev) = jobs.events.recv() => {
                let abandoned = jobs.running.get(&ev.job()).is_some_and(|r| r.abandoned);
                if abandoned || resuming.contains(&ev.job()) {
                    let freed = matches!(ev, JobEvent::SlotFree(_) | JobEvent::Freed(..));
                    jobs.apply(ev);
                    if freed && let Some(end) = slot_freed(&mut tx, jobs, &resuming).await? {
                        return Ok(end);
                    }
                    continue;
                }
                match ev {
                    JobEvent::Log(job, data) => {
                        // sent at the next batch tick, or now once a frame is full
                        if let Some(r) = jobs.running.get_mut(&job) {
                            r.log.push(&data);
                            if r.log.unsent().len() >= FRAME_MAX {
                                flush(&mut tx, job, r).await?;
                            }
                        }
                    }
                    JobEvent::Phase(job, phase, at_unix_ms) => {
                        if let Some(r) = jobs.running.get_mut(&job) {
                            r.reports.push(RunnerMsg::Phase { job, phase, at_unix_ms });
                            send_reports(&mut tx, r).await?;
                        }
                    }
                    JobEvent::Transfer(job, report) => {
                        let report = RunnerMsg::Transfer { job, report };
                        match jobs.running.get_mut(&job) {
                            Some(r) => {
                                r.reports.push(report);
                                send_reports(&mut tx, r).await?;
                            }
                            // of a cache saved after the job's result, recorded already
                            None => tx.send(send(report)).await.context("sending a transfer")?,
                        }
                    }
                    JobEvent::Pinned(job, reference, digest) => {
                        if let Some(r) = jobs.running.get_mut(&job) {
                            r.reports.push(RunnerMsg::ActionPinned { job, reference, digest });
                            send_reports(&mut tx, r).await?;
                        }
                    }
                    JobEvent::Done(job, result) => {
                        if jobs.ended(job, result)
                            && let Some(r) = jobs.running.get_mut(&job)
                        {
                            flush(&mut tx, job, r).await?;
                            // kept until the server answers `Recorded`
                            report(&mut tx, job, r).await?;
                        }
                    }
                    JobEvent::Freed(job, result) => {
                        // an executor that sent no result before: it's this one
                        if jobs.freed(job, result)
                            && let Some(r) = jobs.running.get_mut(&job)
                        {
                            flush(&mut tx, job, r).await?;
                            report(&mut tx, job, r).await?;
                        }
                        if let Some(end) = slot_freed(&mut tx, jobs, &resuming).await? {
                            return Ok(end);
                        }
                    }
                    JobEvent::SlotFree(job) => {
                        jobs.slot_free(job);
                        if let Some(end) = slot_freed(&mut tx, jobs, &resuming).await? {
                            return Ok(end);
                        }
                    }
                }
            }
            msg = rx.next() => {
                let text = match msg {
                    None | Some(Ok(Message::Close(_))) => return Ok(End::Closed),
                    Some(Err(e)) => return Err(anyhow::Error::from(e).into()),
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(_)) => continue,
                };
                let msg = match serde_json::from_str::<ServerMsg>(&text) {
                    Ok(m) => m,
                    // a newer server's message this runner doesn't know
                    Err(e) => {
                        warn!("ignoring a message this runner doesn't understand: {e}");
                        continue;
                    }
                };
                match msg {
                    ServerMsg::Assign { job } => {
                        let id = job.id;
                        if jobs.running.contains_key(&id) || jobs.holding.contains_key(&id) {
                            // e.g. a late copy the server canceled, not over yet, or
                            // one still removing what it left behind: its containers
                            // and volumes are named and labelled after the job
                            info!(job = %id, "rejecting job: still running it");
                            tx.send(send(RunnerMsg::Reject { job: id, reason: "already running this job".into() }))
                                .await
                                .context("rejecting a job")?;
                            continue;
                        }
                        let at = jobs.executor_for(&job);
                        let free = at.map_or(0, |i| jobs.free(i));
                        match (at, free) {
                            (Some(at), 1..) => {
                                let executor = jobs.executors[at].clone();
                                info!(job = %id, name = %job.name, "job accepted");
                                tx.send(send(RunnerMsg::Accept { job: id })).await.context("accepting a job")?;
                                let (cancel, cancelled) = watch::channel(false);
                                let log = Log::new(id, jobs.tx.clone());
                                let said = log.clone();
                                let run = executor.run(*job, log, Cancel(cancelled));
                                let done = jobs.tx.clone();
                                tokio::spawn(async move {
                                    // in a task of its own: after a panic, its slot is still given back
                                    let result = tokio::spawn(run).await.unwrap_or_else(|e| {
                                        error!(job = %id, error = %e, "running a job");
                                        said.line("the runner failed while it ran this job: its own log says more");
                                        JobResult::failed(FailureReason::RunnerSystemFailure, None)
                                    });
                                    let _ = done.send(JobEvent::Freed(id, result));
                                });
                                jobs.holding.insert(id, Holding { cancel: cancel.clone(), executor: at, slot: true });
                                jobs.running.insert(id, Running { cancel, log: Backlog::default(), result: None, reports: Vec::new(), reports_sent: 0, abandoned: false });
                                tx.send(send(RunnerMsg::Capacity { executors: jobs.executors() })).await.context("sending capacity")?;
                            }
                            (at, _) => {
                                let reason = match (at, job.image.is_none()) {
                                    (Some(_), _) => "no free slot",
                                    (None, true) => "no host executor (a job without an image runs on one)",
                                    (None, false) => "no executor available yet",
                                };
                                info!(job = %id, "rejecting job: {reason}");
                                tx.send(send(RunnerMsg::Reject { job: id, reason: reason.into() })).await.context("rejecting a job")?;
                            }
                        }
                    }
                    // also a job just accepted: the server gave up waiting for the answer
                    ServerMsg::Cancel { job } => match jobs.running.get(&job) {
                        Some(r) => {
                            info!(%job, "job canceled by the server");
                            let _ = r.cancel.send(true);
                        }
                        None => debug!(%job, "cancel for a job this runner doesn't run"),
                    },
                    ServerMsg::Resumed { jobs: answers } => {
                        let mut known: HashSet<JobId> = HashSet::new();
                        for a in answers {
                            if !resuming.contains(&a.job) {
                                continue;
                            }
                            known.insert(a.job);
                            let Some(r) = jobs.running.get_mut(&a.job) else { continue };
                            match a.action {
                                ResumeAction::Abandon => {
                                    info!(job = %a.job, "the server gave up on this job: stopping it");
                                    r.abandon();
                                    continue;
                                }
                                ResumeAction::Cancel => {
                                    let _ = r.cancel.send(true);
                                }
                                ResumeAction::Continue => {}
                            }
                            r.log.resume(a.log_offset);
                            flush(&mut tx, a.job, r).await?;
                            r.reports_sent = 0;
                            send_reports(&mut tx, r).await?;
                            if r.result.is_some() {
                                report(&mut tx, a.job, r).await?;
                            }
                        }
                        // a resumed job the server didn't answer for: it doesn't know it
                        // (jobs accepted on this connection are not in question)
                        for (job, r) in jobs.running.iter_mut() {
                            if resuming.contains(job) && !known.contains(job) {
                                r.abandon();
                            }
                        }
                        // one that had ended already has nothing left to clean up
                        jobs.running.retain(|_, r| !(r.abandoned && r.result.is_some()));
                        resuming.clear();
                        tx.send(send(RunnerMsg::Capacity { executors: jobs.executors() })).await.context("sending capacity")?;
                    }
                    ServerMsg::Recorded { job } => {
                        jobs.running.remove(&job);
                        for e in &jobs.executors {
                            e.recorded(job);
                        }
                        if jobs.draining && jobs.idle() {
                            return Ok(End::Drained);
                        }
                    }
                    ServerMsg::Drain => {
                        info!("the server asked for no more jobs");
                        jobs.draining = true;
                        if jobs.idle() {
                            return Ok(End::Drained);
                        }
                    }
                    ServerMsg::Refused { reason, message } => return Err(SessionError::Refused { reason, message }),
                    ServerMsg::LogAck { acks } => {
                        for a in acks {
                            if let Some(r) = jobs.running.get_mut(&a.job) {
                                r.log.stored(a.offset);
                            }
                        }
                    }
                    ServerMsg::Hint { .. } => {}
                    other @ (ServerMsg::Challenge { .. } | ServerMsg::Welcome(_)) => return Err(unexpected(other)),
                }
            }
        }
    }
}

type Sink =
    futures::stream::SplitSink<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, Message>;

/// Send the part of the job's log the server doesn't have yet.
async fn flush(tx: &mut Sink, job: JobId, r: &mut Running) -> Result<(), SessionError> {
    while let Some(piece) = r.log.unsent().chunks(FRAME_MAX).next() {
        let (data, len) = (frame::encode(job, r.log.sent, piece), piece.len() as u64);
        tx.send(Message::binary(data)).await.context("sending the log")?;
        r.log.sent += len;
    }
    Ok(())
}

/// Send the job's phases and transfer reports not sent on this connection yet.
async fn send_reports(tx: &mut Sink, r: &mut Running) -> Result<(), SessionError> {
    while let Some(m) = r.reports.get(r.reports_sent) {
        let text = serde_json::to_string(m).expect("messages serialize");
        tx.send(Message::text(text)).await.context("sending a phase or a transfer")?;
        r.reports_sent += 1;
    }
    Ok(())
}

/// Tell the server how the job ended (its whole log was flushed before).
async fn report(tx: &mut Sink, job: JobId, r: &Running) -> Result<(), SessionError> {
    let result = r.result.clone().expect("only finished jobs are reported");
    let finished = Finished {
        job,
        outcome: result.outcome,
        failure_reason: result.failure_reason,
        exit_code: result.exit_code,
        log_offset: r.log.end(),
        outputs: result.outputs,
    };
    let text = serde_json::to_string(&RunnerMsg::Finished(finished)).expect("messages serialize");
    tx.send(Message::text(text)).await.context("reporting a finished job")?;
    info!(%job, outcome = ?result.outcome, "job finished");
    Ok(())
}

/// A slot may be free again, or a job's last trace gone: a draining runner
/// with nothing left stops, any other tells the server, which gives nothing
/// after a rejection until told (once resumed: it hears it then otherwise).
async fn slot_freed(tx: &mut Sink, jobs: &Jobs, resuming: &HashSet<JobId>) -> Result<Option<End>, SessionError> {
    if jobs.draining && jobs.idle() {
        return Ok(Some(End::Drained));
    }
    if resuming.is_empty() {
        let text = serde_json::to_string(&RunnerMsg::Capacity { executors: jobs.executors() }).expect("messages serialize");
        tx.send(Message::text(text)).await.context("sending capacity")?;
    }
    Ok(None)
}

/// The next control message, skipping pings and the like.
async fn recv<S>(rx: &mut S) -> Result<ServerMsg, SessionError>
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let msg = tokio::time::timeout(HANDSHAKE_TIMEOUT, rx.next())
            .await
            .map_err(|_| SessionError::Protocol("the server stopped answering during the handshake".into()))?;
        match msg {
            None | Some(Ok(Message::Close(_))) => {
                return Err(SessionError::Protocol("closed during the handshake".into()));
            }
            Some(Err(e)) => return Err(anyhow::Error::from(e).into()),
            Some(Ok(Message::Text(t))) => {
                return serde_json::from_str(&t).map_err(|e| SessionError::Protocol(format!("bad message: {e}")));
            }
            Some(Ok(_)) => {}
        }
    }
}

fn unexpected(msg: ServerMsg) -> SessionError {
    match msg {
        ServerMsg::Refused { reason, message } => SessionError::Refused { reason, message },
        other => SessionError::Protocol(format!("unexpected message: {other:?}")),
    }
}

fn hello(cfg: &Config, jobs: &Jobs) -> Hello {
    let mut executors = jobs.executors();
    if executors.is_empty() && cfg.docker.slots > 0 {
        // advertised, but the executor is still to come: no free slot yet
        executors.push(ExecutorInfo { kind: ExecutorKind::Docker, slots_total: cfg.docker.slots, slots_free: 0, limits: None });
    }
    Hello {
        protocol: PROTOCOL_VERSION,
        runner_id: cfg.runner_id,
        runner_version: crate::VERSION.to_owned(),
        name: cfg.name.clone(),
        platform: Platform::current(),
        executors,
        host: jobs.host_usage(),
        features: vec![forgust_runner_protocol::message::FEATURE_IMAGE_OPTIONS.to_owned()],
    }
}

/// `https://host/` → `wss://host/api/runner/v1/connect`
pub fn ws_url(base: &str) -> Result<String> {
    let base = normalize_url(base);
    let rest = if let Some(r) = base.strip_prefix("https://") {
        format!("wss://{r}")
    } else if let Some(r) = base.strip_prefix("http://") {
        format!("ws://{r}")
    } else {
        anyhow::bail!("the instance URL must start with https:// or http://: {base}");
    };
    Ok(format!("{rest}{CONNECT_PATH}"))
}

/// ±20%, so a server restart isn't met by every runner at the same instant.
fn jitter(d: Duration) -> Duration {
    d.mul_f64(0.8 + rand::random::<f64>() * 0.4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_url() {
        assert_eq!(ws_url("https://forge.example/").unwrap(), "wss://forge.example/api/runner/v1/connect");
        assert_eq!(ws_url("http://localhost:8080").unwrap(), "ws://localhost:8080/api/runner/v1/connect");
        assert!(ws_url("forge.example").is_err());
    }

    #[test]
    fn a_log_keeps_what_the_server_has_not_stored() {
        let mut log = Backlog::default();
        log.push(b"0123456789");
        log.sent = 8;
        // an ack behind what was sent is the usual one: nothing goes out again
        log.stored(5);
        assert_eq!((log.kept.as_slice(), log.unsent(), log.end()), (&b"56789"[..], &b"89"[..], 10));
        // an older one changes nothing
        log.stored(3);
        assert_eq!((log.start, log.sent), (5, 8));
        // a new connection: from the server's offset
        log.resume(6);
        assert_eq!((log.unsent(), log.end()), (&b"6789"[..], 10));
        // more than was sent on this connection is there: from an earlier one
        log.stored(9);
        assert_eq!(log.unsent(), b"9");
        // an offset it can't have, on either side
        log.resume(2);
        assert_eq!(log.unsent(), b"9");
        log.stored(99);
        assert_eq!((log.unsent(), log.end()), (&b""[..], 10));
    }
}
