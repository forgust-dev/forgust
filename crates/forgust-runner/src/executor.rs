//! What runs a job. The connection hands each accepted job to an
//! [`Executor`] with a [`Log`] to write to and a [`Cancel`] to watch; the
//! executor returns how the job ended. Docker comes first (RUN-9).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use forgust_runner_protocol::job::{Job, JobId};
use forgust_runner_protocol::message::{ExecutorKind, FailureReason, Outcome, Phase};
use tokio::sync::{mpsc, watch};

/// How a job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobResult {
    pub outcome: Outcome,
    pub failure_reason: Option<FailureReason>,
    /// Exit code of the step that failed the job, if it was a script.
    pub exit_code: Option<i32>,
}

impl JobResult {
    pub fn success() -> Self {
        Self { outcome: Outcome::Success, failure_reason: None, exit_code: None }
    }

    pub fn failed(reason: FailureReason, exit_code: Option<i32>) -> Self {
        Self { outcome: Outcome::Failed, failure_reason: Some(reason), exit_code }
    }

    pub fn canceled() -> Self {
        Self { outcome: Outcome::Canceled, failure_reason: None, exit_code: None }
    }
}

/// Runs jobs.
pub trait Executor: Send + Sync + 'static {
    fn kind(&self) -> ExecutorKind;
    /// How many jobs it runs at once.
    fn slots(&self) -> u32;
    /// Run `job` to its end. Stop soon after `cancel` fires, and return
    /// [`JobResult::canceled`] then.
    fn run(&self, job: Job, log: Log, cancel: Cancel) -> Pin<Box<dyn Future<Output = JobResult> + Send>>;
    /// How long a canceled job may take to stop and clean up after itself:
    /// a stopping runner waits this long for its jobs.
    fn stop_grace(&self) -> Duration {
        Duration::from_secs(30)
    }
}

/// What a running job tells the connection.
pub(crate) enum JobEvent {
    Log(JobId, Vec<u8>),
    /// A phase starts, at this Unix time in milliseconds.
    Phase(JobId, Phase, u64),
    Done(JobId, JobResult),
}

impl JobEvent {
    pub(crate) fn job(&self) -> JobId {
        match self {
            JobEvent::Log(job, _) | JobEvent::Phase(job, ..) | JobEvent::Done(job, _) => *job,
        }
    }
}

/// Where a running job writes its log. Never blocks: the connection sends it
/// on, keeping it while the server is unreachable.
///
/// Each line gets GitLab's timestamp prefix (what gitlab-runner 17+ writes,
/// and what the log view reads): `<RFC3339> 00<O|E><+| >`, `+` when the line
/// continues one written in an earlier piece. Stamped here, as the output
/// comes, so times stay right when the connection is down.
#[derive(Clone)]
pub struct Log {
    pub(crate) job: JobId,
    pub(crate) tx: mpsc::UnboundedSender<JobEvent>,
    /// Whether the last piece ended in the middle of a line.
    pub(crate) mid_line: Arc<Mutex<bool>>,
}

impl Log {
    pub(crate) fn new(job: JobId, tx: mpsc::UnboundedSender<JobEvent>) -> Self {
        Self { job, tx, mid_line: Arc::new(Mutex::new(false)) }
    }

    /// Output of the job (its stdout).
    pub fn write(&self, data: impl Into<Vec<u8>>) {
        self.stamped(&data.into(), b'O');
    }

    /// Diagnostics (shown as stderr).
    pub fn write_stderr(&self, data: impl Into<Vec<u8>>) {
        self.stamped(&data.into(), b'E');
    }

    fn stamped(&self, data: &[u8], stream: u8) {
        if data.is_empty() {
            return;
        }
        // held while sending: pieces from clones keep their order
        let mut mid = self.mid_line.lock().unwrap_or_else(|e| e.into_inner());
        let out = stamp(data, stream, &now_rfc3339(), &mut mid);
        let _ = self.tx.send(JobEvent::Log(self.job, out));
    }

    /// `text` and a newline.
    pub fn line(&self, text: &str) {
        self.write(format!("{text}\n"));
    }

    /// A phase of the job starts (timings on the job page).
    pub fn phase(&self, phase: Phase) {
        // when it starts, not when it is sent (maybe after a reconnect)
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let _ = self.tx.send(JobEvent::Phase(self.job, phase, at));
    }
}

/// `data` with a prefix on each line; a piece that ends mid-line is closed
/// with a newline, and the next piece's prefix says it continues (`+`).
fn stamp(data: &[u8], stream: u8, time: &str, mid_line: &mut bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 40);
    for piece in data.split_inclusive(|b| *b == b'\n') {
        out.extend_from_slice(time.as_bytes());
        out.extend_from_slice(b" 00");
        out.push(stream);
        out.push(if *mid_line { b'+' } else { b' ' });
        out.extend_from_slice(piece);
        *mid_line = !piece.ends_with(b"\n");
        if *mid_line {
            out.push(b'\n');
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_stamped_and_continued() {
        let mut mid = false;
        let t = "2026-12-07T19:51:06.000000Z";
        let mut out = stamp(b"one\ntw", b'O', t, &mut mid);
        out.extend(stamp(b"o\n", b'O', t, &mut mid));
        out.extend(stamp(b"oops\n", b'E', t, &mut mid));
        assert_eq!(String::from_utf8(out).unwrap(), format!("{t} 00O one\n{t} 00O tw\n{t} 00O+o\n{t} 00E oops\n"));
        assert!(!mid);
    }
}
