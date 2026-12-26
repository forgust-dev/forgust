//! Writes the logs a Forgust runner's connection receives, and the ends of
//! its jobs, apart from the connection: a job that prints a lot, or whose
//! write waits on the database, holds back neither the other jobs' logs nor
//! the jobs to hand out. Each job has a task of its own, which writes its
//! pieces in order, those that came while the last write went on in one, then
//! records its end.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use forgust_db::ci::Append;
use forgust_runner_protocol::ServerMsg;
use forgust_runner_protocol::job::JobId;
use forgust_runner_protocol::message::{Finished, LogAck};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use crate::ci::forgust_runner::{finished, holds};
use crate::ci::{pipeline, trace};
use crate::state::AppState;

/// Log bytes a connection may have waiting to be written: past that it reads
/// nothing more until some are, so a runner faster than the database slows
/// down rather than fill the memory.
const MAX_WAITING: usize = 8 << 20;
/// The most pieces written at once.
const MAX_BATCH: usize = 64;
/// The waits before a piece the database refused is tried again.
const RETRIES: [Duration; 4] =
    [Duration::from_millis(100), Duration::from_millis(400), Duration::from_millis(1000), Duration::from_millis(2500)];

/// The logs of one connection's jobs.
pub(super) struct Logs {
    state: AppState,
    runner: i64,
    /// The connection, among the runner's.
    conn: u64,
    /// Where each job's writer takes what comes of it.
    writers: HashMap<i64, mpsc::UnboundedSender<Item>>,
    /// [`MAX_WAITING`], less what waits.
    room: Arc<Semaphore>,
    /// Where writers put what the runner is to be told.
    answers: mpsc::UnboundedSender<ServerMsg>,
}

enum Item {
    Piece(Piece),
    /// The job ended: its last item.
    End(Finished),
}

struct Piece {
    offset: u64,
    data: Bytes,
    /// Its bytes' room, given back once they're written.
    room: OwnedSemaphorePermit,
}

impl Logs {
    /// The logs of the jobs of `runner`, connected as `conn`, and what to
    /// send it about them.
    pub(super) fn new(state: AppState, runner: i64, conn: u64) -> (Self, mpsc::UnboundedReceiver<ServerMsg>) {
        let (answers, rx) = mpsc::unbounded_channel();
        (Self { state, runner, conn, writers: HashMap::new(), room: Arc::new(Semaphore::new(MAX_WAITING)), answers }, rx)
    }

    /// Have `data` written at `offset` of `job`'s log, once there's room.
    pub(super) async fn write(&mut self, job: i64, offset: u64, data: Bytes) {
        let bytes = data.len().min(MAX_WAITING) as u32;
        // never closed
        let Ok(room) = self.room.clone().acquire_many_owned(bytes).await else { return };
        self.give(job, Item::Piece(Piece { offset, data, room }));
    }

    /// Have the job's end recorded, once all that came of its log is
    /// written; the runner is then told.
    pub(super) fn end(&mut self, f: Finished) {
        let job = f.job.0;
        self.give(job, Item::End(f));
        self.writers.remove(&job);
    }

    /// `item` to `job`'s writer; to a new one for its first, or when the last
    /// one stopped (the job wasn't this runner's any more).
    fn give(&mut self, job: i64, mut item: Item) {
        if let Some(writer) = self.writers.get(&job) {
            match writer.send(item) {
                Ok(()) => return,
                Err(refused) => item = refused.0,
            }
        }
        // those that stopped are forgotten
        self.writers.retain(|_, w| !w.is_closed());
        let (items, rx) = mpsc::unbounded_channel();
        let _ = items.send(item);
        let writer = JobLog { state: self.state.clone(), runner: self.runner, conn: self.conn, job, answers: self.answers.clone() };
        tokio::spawn(writer.write(rx));
        self.writers.insert(job, items);
    }
}

/// What came of a piece.
enum Written {
    /// Stored, or there already.
    Stored,
    /// The job is no longer the runner's to write to.
    NotHeld,
    /// Not stored, however often it was tried.
    Lost,
}

/// One job's writer.
struct JobLog {
    state: AppState,
    runner: i64,
    conn: u64,
    job: i64,
    answers: mpsc::UnboundedSender<ServerMsg>,
}

impl JobLog {
    /// Write the job's pieces as they come, then its end. Once the job is no
    /// longer the runner's to write to, takes nothing more, and drops the
    /// pieces already there.
    async fn write(self, mut items: mpsc::UnboundedReceiver<Item>) {
        let mut batch = Vec::new();
        // whether the job is still the runner's to write to
        let mut held = true;
        while items.recv_many(&mut batch, MAX_BATCH).await > 0 {
            let mut waiting = batch.drain(..).peekable();
            while let Some(item) = waiting.next() {
                let first = match item {
                    Item::Piece(p) => p,
                    Item::End(f) => {
                        let recorded = ServerMsg::Recorded { job: f.job };
                        finished(&self.state, self.runner, f).await;
                        // also for a job that isn't (or no longer) this runner's: it can drop it
                        let _ = self.answers.send(recorded);
                        continue;
                    }
                };
                if !held {
                    continue;
                }
                if trace::over_cap(&self.state, first.offset, first.data.len()) {
                    self.over_cap().await;
                    held = false;
                    continue;
                }
                // those that follow it go with it
                let (offset, mut data, mut room) = (first.offset, Vec::from(first.data), first.room);
                while let Some(Item::Piece(p)) = waiting.next_if(|next| {
                    matches!(next, Item::Piece(p) if p.offset == offset + data.len() as u64
                        && !trace::over_cap(&self.state, p.offset, p.data.len()))
                }) {
                    data.extend_from_slice(&p.data);
                    room.merge(p.room);
                }
                match self.append(offset, &data).await {
                    Written::Stored => {}
                    Written::NotHeld => held = false,
                    // what follows can't be stored without it, nor the job's end
                    // recorded: the runner comes back, and resumes from what is stored
                    Written::Lost => {
                        self.state.forgust_runners.remove(self.runner, self.conn);
                        drop(room);
                        drop(waiting);
                        // takes the rest, until the connection is gone: no other writer may
                        while items.recv().await.is_some() {}
                        return;
                    }
                }
            }
            drop(waiting);
            if !held {
                items.close();
            }
        }
    }

    /// Store `data` at `offset`, tried again for a few seconds while the
    /// database refuses it.
    async fn append(&self, offset: u64, data: &[u8]) -> Written {
        let keep = |b: &forgust_db::ci::Build| b.runner_id == Some(self.runner) && pipeline::holds_runner(&b.status);
        let mut waits = RETRIES.iter();
        loop {
            match trace::append(&self.state, self.job, offset as i64, data, keep).await {
                // a mismatch: sent again, and stored already
                Ok(Some((Append::Ok(size) | Append::RangeMismatch(size), _))) => {
                    let ack = LogAck { job: JobId(self.job), offset: size.max(0) as u64 };
                    let _ = self.answers.send(ServerMsg::LogAck { acks: vec![ack] });
                    return Written::Stored;
                }
                Ok(None) => return Written::NotHeld,
                Err(e) => {
                    let wait = waits.next();
                    tracing::warn!(job = self.job, error = %e, again = wait.is_some(), "a piece of a job's log not stored");
                    let Some(wait) = wait else { return Written::Lost };
                    tokio::time::sleep(*wait).await;
                }
            }
        }
    }

    /// The cap holds whoever writes: the job fails, and the runner stops it.
    async fn over_cap(&self) {
        if holds(&self.state, self.runner, JobId(self.job)).await.is_none() {
            return;
        }
        if let Err(e) = pipeline::finish_job(&self.state, self.job, "failed", Some("trace_size_exceeded"), None).await {
            tracing::warn!(job = self.job, error = %e, "job over its log limit not failed");
        }
        let _ = self.answers.send(ServerMsg::Cancel { job: JobId(self.job) });
    }
}
