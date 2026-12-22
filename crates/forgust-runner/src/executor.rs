//! What runs a job. The connection hands each accepted job to an
//! [`Executor`] with a [`Log`] to write to and a [`Cancel`] to watch; the
//! executor returns how the job ended. Docker comes first.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use forgust_runner_protocol::job::{Job, JobId};
use forgust_runner_protocol::message::{CacheUsage, ExecutorKind, FailureReason, HostUsage, JobLimits, Outcome, Phase, TransferReport};
use tokio::sync::{mpsc, watch};

/// How a job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobResult {
    pub outcome: Outcome,
    pub failure_reason: Option<FailureReason>,
    /// Exit code of the step that failed the job, if it was a script.
    pub exit_code: Option<i32>,
    /// The job's outputs.
    pub outputs: std::collections::BTreeMap<String, String>,
}

impl JobResult {
    pub fn success() -> Self {
        Self { outcome: Outcome::Success, failure_reason: None, exit_code: None, outputs: Default::default() }
    }

    pub fn failed(reason: FailureReason, exit_code: Option<i32>) -> Self {
        Self { outcome: Outcome::Failed, failure_reason: Some(reason), exit_code, outputs: Default::default() }
    }

    pub fn canceled() -> Self {
        Self { outcome: Outcome::Canceled, failure_reason: None, exit_code: None, outputs: Default::default() }
    }
}

/// Runs jobs.
pub trait Executor: Send + Sync + 'static {
    fn kind(&self) -> ExecutorKind;
    /// How many jobs it runs at once.
    fn slots(&self) -> u32;
    /// Run `job` to its end, its environment removed. Stop soon after
    /// `cancel` fires, and return [`JobResult::canceled`] then. Its result may
    /// go out before this resolves, with [`Log::finished`], and its slot be
    /// free, with [`Log::slot_free`], while what it left behind is being
    /// removed; the runner doesn't stop, nor takes the same job again, until
    /// this resolves.
    fn run(&self, job: Job, log: Log, cancel: Cancel) -> Pin<Box<dyn Future<Output = JobResult> + Send>>;
    /// How long a canceled job may take to stop and clean up after itself:
    /// a stopping runner waits this long for its jobs.
    fn stop_grace(&self) -> Duration {
        Duration::from_secs(30)
    }
    /// The most each job may use.
    fn limits(&self) -> JobLimits {
        JobLimits::default()
    }
    /// The caches it keeps on this host, if any (Admin > Runners).
    fn cache_usage(&self) -> Option<CacheUsage> {
        None
    }
    /// The machine its jobs run on, when it's known.
    fn host_usage(&self) -> Option<HostUsage> {
        None
    }
    /// The server recorded `job`'s end: its pipeline has moved on.
    fn recorded(&self, _job: JobId) {}
    /// The runner stops, its jobs ended: remove what was made ahead for
    /// later jobs.
    fn shutdown(&self) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async {})
    }
}

/// What a running job tells the connection.
pub(crate) enum JobEvent {
    Log(JobId, Vec<u8>),
    /// A phase starts, at this Unix time in milliseconds.
    Phase(JobId, Phase, u64),
    /// A transfer step ended.
    Transfer(JobId, TransferReport),
    /// A function called by tag was pinned: (reference, digest).
    Pinned(JobId, String, String),
    /// The job's result, sent early by its executor ([`Log::finished`]).
    Done(JobId, JobResult),
    /// Nothing of the job runs any more, sent early by its executor
    /// ([`Log::slot_free`]): another may run in its slot.
    SlotFree(JobId),
    /// The job's `run` resolved, with its result: nothing is left of it.
    Freed(JobId, JobResult),
}

impl JobEvent {
    pub(crate) fn job(&self) -> JobId {
        match self {
            JobEvent::Log(job, _)
            | JobEvent::Phase(job, ..)
            | JobEvent::Transfer(job, _)
            | JobEvent::Pinned(job, ..)
            | JobEvent::Done(job, _)
            | JobEvent::SlotFree(job)
            | JobEvent::Freed(job, _) => *job,
        }
    }
}

/// Where a running job writes its log. Never blocks: the connection sends it
/// on, keeping it while the server is unreachable.
///
/// Each line gets its timestamp prefix (what the log view reads, in
/// GitLab's format for glab): `<RFC3339> 00<O|E><+| >`, `+` when the line
/// continues one written in an earlier piece. Stamped here, as the output
/// comes, so times stay right when the connection is down.
#[derive(Clone)]
pub struct Log {
    pub(crate) job: JobId,
    pub(crate) tx: mpsc::UnboundedSender<JobEvent>,
    /// Whether the last piece ended in the middle of a line.
    pub(crate) mid_line: Arc<Mutex<bool>>,
    /// The job's result is out: its log and its phases with it.
    over: Arc<AtomicBool>,
}

impl Log {
    pub(crate) fn new(job: JobId, tx: mpsc::UnboundedSender<JobEvent>) -> Self {
        Self { job, tx, mid_line: Default::default(), over: Default::default() }
    }

    /// The job's result, to report before its environment is removed: the
    /// first one given counts. What's written from then on (of the caches
    /// saved after it) goes to the runner's own log.
    pub fn finished(&self, result: JobResult) {
        if !self.over.swap(true, Ordering::Relaxed) {
            let _ = self.tx.send(JobEvent::Done(self.job, result));
        }
    }

    /// Nothing of the job runs any more (its processes, its services): its
    /// slot may go to another while its files are removed and its caches sent.
    pub fn slot_free(&self) {
        let _ = self.tx.send(JobEvent::SlotFree(self.job));
    }

    /// Output of the job (its stdout).
    pub fn write(&self, data: impl Into<Vec<u8>>) {
        self.stamped(&data.into(), forgust_runner_protocol::log::STDOUT);
    }

    /// Diagnostics (shown as stderr).
    pub fn write_stderr(&self, data: impl Into<Vec<u8>>) {
        self.stamped(&data.into(), forgust_runner_protocol::log::STDERR);
    }

    fn stamped(&self, data: &[u8], stream: u8) {
        if data.is_empty() {
            return;
        }
        if self.over.load(Ordering::Relaxed) {
            tracing::info!(job = %self.job, "after its result: {}", String::from_utf8_lossy(data).trim_end());
            return;
        }
        // held while sending: pieces from clones keep their order
        let mut mid = self.mid_line.lock().unwrap_or_else(|e| e.into_inner());
        let out = forgust_runner_protocol::log::encode(data, stream, &now_rfc3339(), &mut mid);
        let _ = self.tx.send(JobEvent::Log(self.job, out));
    }

    /// `text` and a newline.
    pub fn line(&self, text: &str) {
        self.write(format!("{text}\n"));
    }

    /// A phase of the job starts (timings on the job page).
    pub fn phase(&self, phase: Phase) {
        if self.over.load(Ordering::Relaxed) {
            return;
        }
        // when it starts, not when it is sent (maybe after a reconnect)
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let _ = self.tx.send(JobEvent::Phase(self.job, phase, at));
    }

    /// A function the job's functions called by tag, as this runner pinned it.
    pub fn pinned(&self, reference: &str, digest: &str) {
        let _ = self.tx.send(JobEvent::Pinned(self.job, reference.to_owned(), digest.to_owned()));
    }

    /// What a transfer step moved (CI analytics).
    pub fn transfer(&self, report: TransferReport) {
        let _ = self.tx.send(JobEvent::Transfer(self.job, report));
    }
}

/// Now, as `2026-12-07T19:51:06.163617Z`.
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

/// Fires when the server cancels the job (or the runner stops).
#[derive(Clone)]
pub struct Cancel(pub(crate) watch::Receiver<bool>);

impl Cancel {
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    /// Resolves once the job is canceled.
    pub async fn cancelled(&mut self) {
        // a closed channel: the connection is gone for good, which cancels too
        let _ = self.0.wait_for(|c| *c).await;
    }
}
