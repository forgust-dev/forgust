//! The native protocol of Forgust's own runner, at `/api/runner/v1`:
//!
//! - `POST /register`: a runner made in Forgust (Admin > Runners, group or
//!   project settings) becomes a Forgust runner bound to the key the runner
//!   sends. Its token is spent: it no longer works anywhere.
//! - `GET /connect`: one WebSocket per runner process. The runner proves it
//!   holds its key (a signed challenge), then stays connected: heartbeats,
//!   and the jobs of `.forgust/workflows` pipelines pushed to it while it
//!   has free slots, their logs (binary frames) and their results.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aws_lc_rs::signature::{ML_DSA_65, ParsedPublicKey, UnparsedPublicKey};
use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Json, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use ed25519_dalek::{Signature, VerifyingKey};
use forgust_db::ci::{Build, Registration, Runner};
use forgust_runner_protocol::auth::{
    KeyAlg, KeyUpgrade, NONCE_LEN, PublicKey, challenge_payload, normalize_url, split_token, upgrade_payload,
};
use forgust_runner_protocol::job::JobId;
use forgust_runner_protocol::message::{
    FEATURE_IMAGE_OPTIONS, FailureReason, Finished, HostUsage, MAX_CACHE_PROJECTS, Outcome, RefuseReason, ResumeAction, ResumeJob,
    ResumedJob, Welcome,
};
use forgust_runner_protocol::register::{RegisterError, RegisterRequest, RegisterResponse};
use forgust_runner_protocol::{PROTOCOL_VERSION, RunnerMsg, ServerMsg, frame};
use futures::FutureExt;
use tokio::sync::mpsc;

use crate::auth::ClientIp;
use crate::ci::runner_logs::Logs;
use crate::ci::{pipeline, workflows};
use crate::crypto;
use crate::events::Event;
use crate::runner_tls::OverTls;
use crate::state::AppState;

/// This server's version, as runners see it.
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Each handshake step must come within this.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Of a public key, in bytes.
const ML_DSA_65_KEY_LEN: usize = 1952;
/// Largest message a runner may send (log frames are far smaller).
const MAX_MESSAGE: usize = 16 << 20;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/register", post(register))
        .route("/connect", get(connect))
        .route("/ca", get(authority))
        .merge(crate::ci::transfers::router())
        .merge(crate::ci::actions::router())
}

// ---------------------------------------------------------------- connected runners

/// Forgust runners connected to this server process. The dispatcher
/// sends jobs through it.
#[derive(Default)]
pub struct Connected {
    conns: Mutex<HashMap<i64, Conn>>,
    next: AtomicU64,
}

struct Conn {
    id: u64,
    tx: mpsc::Sender<ServerMsg>,
}

impl Connected {
    /// Register a new connection of `runner`. An older one is closed: its
    /// sender drops, which ends its session.
    fn insert(&self, runner: i64, tx: mpsc::Sender<ServerMsg>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.conns.lock().unwrap().insert(runner, Conn { id, tx });
        id
    }

    /// Close connection `id` of `runner`, unless a newer one took its place.
    pub(super) fn remove(&self, runner: i64, id: u64) {
        let mut conns = self.conns.lock().unwrap();
        if conns.get(&runner).is_some_and(|c| c.id == id) {
            conns.remove(&runner);
        }
    }

    pub fn is_connected(&self, runner: i64) -> bool {
        self.conns.lock().unwrap().contains_key(&runner)
    }

    /// Where to send messages for `runner`, if it is connected.
    pub fn sender(&self, runner: i64) -> Option<mpsc::Sender<ServerMsg>> {
        self.conns.lock().unwrap().get(&runner).map(|c| c.tx.clone())
    }

    /// Close `runner`'s connection, e.g. when it is deleted.
    pub fn disconnect(&self, runner: i64) {
        self.conns.lock().unwrap().remove(&runner);
    }
}

// ---------------------------------------------------------------- registration

async fn register(State(state): State<AppState>, Json(req): Json<RegisterRequest>) -> Response {
    let refuse = |status: StatusCode, message: &str| (status, Json(RegisterError { message: message.into() })).into_response();
    if req.public_key.alg != KeyAlg::MlDsa65 {
        return refuse(StatusCode::BAD_REQUEST, &too_old(&req.runner_version));
    }
    let Some(key) = ml_dsa_key(&req.public_key) else {
        return refuse(StatusCode::BAD_REQUEST, "malformed public key");
    };
    let retired = crypto::token_hash(&crypto::random_token("retired-"));
    let outcome = async {
        let mut tx = state.db.begin().await?;
        let r = forgust_db::ci::register_forgust_runner(&mut tx, &crypto::token_hash(&split_token(&req.token).0), &key, &retired).await?;
        tx.commit().await?;
        anyhow::Ok(r)
    }
    .await;
    match outcome {
        Ok(Registration::Registered(id)) => {
            let info = forgust_db::ci::MachineInfo {
                version: &req.runner_version,
                platform: &req.platform.os,
                architecture: &req.platform.arch,
                ..Default::default()
            };
            if let Err(e) = forgust_db::ci::touch_machine(&state.db, id, info).await {
                tracing::warn!(error = %e, runner = id, "recording the new Forgust runner's details");
            }
            tracing::info!(runner = id, name = %req.name, "Forgust runner registered");
            (StatusCode::CREATED, Json(RegisterResponse { runner_id: id })).into_response()
        }
        Ok(Registration::UnknownToken) => refuse(StatusCode::UNAUTHORIZED, "unknown or already used runner token"),
        Err(e) => {
            tracing::error!(error = %e, "registering a Forgust runner");
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
        }
    }
}

/// The authority of this server's own TLS certificate: a runner compares it to
/// its token's fingerprint before it says anything.
async fn authority(State(state): State<AppState>) -> Response {
    ([(axum::http::header::CONTENT_TYPE, "application/x-pem-file")], state.runner_ca.pem().to_owned()).into_response()
}

// ---------------------------------------------------------------- connection

async fn connect(State(state): State<AppState>, ip: ClientIp, tls: Option<Extension<OverTls>>, ws: WebSocketUpgrade) -> Response {
    let ip = ip.text().unwrap_or_default();
    ws.max_message_size(MAX_MESSAGE).on_upgrade(move |socket| session(state, socket, ip, tls.is_some()))
}

/// A runner's free slots: for jobs with an image (its Docker, micro-VM or
/// Kubernetes executors), and for jobs without one (its host executor).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Free {
    image: u32,
    host: u32,
}

impl Free {
    /// What `executors` have free, less the jobs `offered` (whether each
    /// is a host job) since.
    fn of(executors: &[forgust_runner_protocol::message::ExecutorInfo], offered: impl Iterator<Item = bool>) -> Self {
        let mut free = Self::default();
        for e in executors {
            match e.kind.runs_images() {
                true => free.image = free.image.saturating_add(e.slots_free),
                false => free.host = free.host.saturating_add(e.slots_free),
            }
        }
        for host in offered {
            free.take(host);
        }
        free
    }

    /// A job (a host one or not) was sent: one slot less.
    fn take(&mut self, host: bool) {
        let n = if host { &mut self.host } else { &mut self.image };
        *n = n.saturating_sub(1);
    }

    fn any(&self) -> bool {
        self.image > 0 || self.host > 0
    }
}

/// A runner past the handshake.
struct Admitted {
    runner: i64,
    /// Free slots its `Hello` announced.
    free: Free,
    /// Its name, executors and machine, for the runner pages.
    name: String,
    executors: serde_json::Value,
    resources: Option<serde_json::Value>,
    /// The URL it reached this server at, as it signed it.
    url: Option<String>,
    /// What it supports beyond the protocol's first version.
    features: Vec<String>,
}

/// A runner's answer to `Assign` must come within this.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a session looks for cancels, unanswered assignments and silence.
const TICK: Duration = Duration::from_secs(1);
/// Every this many ticks, a session looks for jobs even without a wake-up.
const LOOK_EVERY_TICKS: u32 = 10;
/// A session sends jobs for this long, then listens to its runner before it goes
/// on: preparing one may wait for the secret storage.
const DISPATCH_FOR: Duration = Duration::from_secs(2);
/// Most messages of a runner read before a dispatch: one that never stops
/// talking still gets jobs.
const READ_FIRST: usize = 256;

/// When an offer made at `at` counts as made, once nothing the runner said
/// between `began` and `now` was read.
fn unread_since(at: Instant, began: Instant, now: Instant) -> Instant {
    at + (now - at.max(began))
}

/// A job sent to the runner, not accepted yet.
struct Offered {
    at: Instant,
    project_id: i64,
    pipeline_id: i64,
    /// A job without an image, for a host executor.
    host: bool,
}

/// One connected runner: what it can take and what it was sent.
struct Session {
    state: AppState,
    runner: i64,
    /// The URL it reached this server's own TLS at; None in clear or through
    /// a proxy.
    via: Option<String>,
    /// Free slots, as the runner last said, less the jobs sent since.
    free: Free,
    /// What it supports, as its `Hello` said.
    features: Vec<String>,
    offered: HashMap<i64, Offered>,
    /// Jobs back in the queue after no answer to their assignment, and
    /// canceled on the runner, until it says it doesn't run them (`Reject`,
    /// or `Finished` after a late `Accept`). Nothing more is sent to it
    /// meanwhile: the same job sent again would be mistaken for the old copy.
    revoked: HashSet<i64>,
    /// Jobs whose cancel was sent.
    cancels: HashSet<i64>,
    /// Look for jobs to send at the next turn.
    look: bool,
    /// There may be more jobs to send: look at the next tick.
    more: bool,
    /// Look up the jobs of this runner being canceled at the next tick.
    check_cancels: bool,
    /// The host's caches as last recorded: written again only when they change.
    cache: Option<forgust_runner_protocol::message::CacheUsage>,
    /// Its jobs' logs, being written.
    logs: Logs,
}

/// Most disks a runner's machine is shown with (they're the runner's own words).
const MAX_DISKS: usize = 8;

/// The runner's machine, as the database stores it (`MachineResources`).
fn resources(host: Option<HostUsage>) -> Option<serde_json::Value> {
    let mut host = host?;
    host.disks.truncate(MAX_DISKS);
    host.disks.iter_mut().for_each(|d| d.holds.truncate(MAX_DISKS));
    serde_json::to_value(host).ok()
}

/// A count from the runner, as the database stores it.
fn db_count(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

async fn session(state: AppState, mut socket: WebSocket, ip: String, over_tls: bool) {
    let admitted = match handshake(&state, &mut socket, &ip, over_tls).await {
        Ok(a) => a,
        Err((reason, message)) => {
            tracing::info!(?reason, %message, %ip, "Forgust runner refused");
            let _ = send(&mut socket, &ServerMsg::Refused { reason, message: message.clone() }).await;
            let _ = socket.send(close(&message)).await;
            return;
        }
    };
    let runner = admitted.runner;
    let (tx, mut rx) = mpsc::channel(64);
    let conn = state.forgust_runners.insert(runner, tx);
    tracing::info!(runner, %ip, free = admitted.free.image, free_host = admitted.free.host, "Forgust runner connected");
    // what the runner pages show; this connection's start names it for its end
    let machine = forgust_db::ci::machine_connected(&state.db, runner, &admitted.name, &admitted.executors, admitted.resources.as_ref());
    let since = match machine.await {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!(runner, error = %e, "recording a Forgust runner's connection");
            None
        }
    };

    let (logs, mut log_answers) = Logs::new(state.clone(), runner, conn);
    let mut s = Session {
        state: state.clone(),
        runner,
        via: admitted.url.filter(|_| over_tls),
        free: admitted.free,
        features: admitted.features,
        offered: HashMap::new(),
        revoked: HashSet::new(),
        cancels: HashSet::new(),
        look: true,
        more: false,
        check_cancels: true,
        cache: None,
        logs,
    };
    let mut wake = state.events.subscribe();
    let mut tick = tokio::time::interval(TICK);
    let mut ticks = 0u32;
    let silence = Duration::from_secs(u64::from(state.cfg.ci.runner_heartbeat_secs.max(1)) * 3);
    let mut heard = Instant::now();
    let end = loop {
        if std::mem::take(&mut s.look) {
            // what it said during the last dispatch comes before the next one: each may
            // be long, and the turns below are taken at random
            let mut said = Ok(());
            for _ in 0..READ_FIRST {
                let Some(msg) = socket.recv().now_or_never() else { break };
                heard = Instant::now();
                said = s.said(&mut socket, msg).await;
                if said.is_err() {
                    break;
                }
            }
            if let Err(e) = said {
                break e;
            }
            let began = Instant::now();
            if let Err(e) = s.dispatch(&mut socket).await {
                break e;
            }
            // what the runner said meanwhile is still unread: it was not silent,
            // and may have accepted what it was sent
            let now = Instant::now();
            heard += now - began;
            for o in s.offered.values_mut() {
                o.at = unread_since(o.at, began, now);
            }
        }
        tokio::select! {
            out = rx.recv() => match out {
                Some(m) => {
                    if send(&mut socket, &m).await.is_err() {
                        break "send failed";
                    }
                }
                None => {
                    let _ = socket.send(close("replaced by a newer connection of this runner")).await;
                    break "replaced";
                }
            },
            msg = socket.recv() => {
                heard = Instant::now();
                if let Err(e) = s.said(&mut socket, msg).await {
                    break e;
                }
            }
            Some(m) = log_answers.recv() => {
                if send(&mut socket, &m).await.is_err() {
                    break "send failed";
                }
            }
            ev = wake.recv() => match ev {
                Ok(Event::JobsQueued { .. }) => s.look = true,
                // a job was canceled: is it one of ours (looked up at the next tick)
                Ok(Event::Job { status, .. }) if status == "canceling" => s.check_cancels = true,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    s.look = true;
                    s.check_cancels = true;
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break "server stopping",
            },
            _ = tick.tick() => {
                if heard.elapsed() > silence {
                    break "silent";
                }
                ticks = ticks.wrapping_add(1);
                if std::mem::take(&mut s.more) || ticks.is_multiple_of(LOOK_EVERY_TICKS) {
                    s.look = true;
                }
                if ticks.is_multiple_of(LOOK_EVERY_TICKS) {
                    s.check_cancels = true;
                }
                let msgs = s.on_tick().await;
                if send_all(&mut socket, msgs).await.is_err() {
                    break "send failed";
                }
            }
        }
    };
    state.forgust_runners.remove(runner, conn);
    tracing::info!(runner, reason = end, "Forgust runner disconnected");
    if let Some(since) = since
        && let Err(e) = forgust_db::ci::machine_disconnected(&state.db, runner, since).await
    {
        tracing::warn!(runner, error = %e, "recording a Forgust runner's disconnection");
    }

    // jobs sent but never accepted: back in the queue, for any runner
    for (id, o) in std::mem::take(&mut s.offered) {
        s.requeue(id, &o).await;
    }
    // jobs it runs: the grace period to come back and resume them
    let since = chrono::Utc::now();
    let grace = Duration::from_secs(state.cfg.ci.runner_grace_secs.into());
    tokio::spawn(async move {
        tokio::time::sleep(grace).await;
        match forgust_db::ci::silent_runner_builds(&state.db, runner, since).await {
            Ok(ids) => {
                for id in ids {
                    tracing::info!(runner, job = id, "the runner did not come back: failing its job");
                    if let Err(e) = pipeline::finish_job(&state, id, "failed", Some("runner_system_failure"), None).await {
                        tracing::warn!(job = id, error = %e, "a job of a lost runner not failed");
                    }
                }
            }
            Err(e) => tracing::warn!(runner, error = %e, "the jobs of a lost runner not looked up"),
        }
    });
}

impl Session {
    /// Something came from the runner (or its connection ended): handled and
    /// answered. `Err`: why the session ends.
    async fn said(&mut self, socket: &mut WebSocket, msg: Option<Result<Message, axum::Error>>) -> Result<(), &'static str> {
        let replies = match msg {
            None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return Err("closed"),
            Some(Ok(Message::Text(text))) => match serde_json::from_str::<RunnerMsg>(&text) {
                Ok(m) => self.handle(m).await,
                // a newer runner's message: ignored
                Err(e) => {
                    tracing::debug!(runner = self.runner, error = %e, "ignoring a runner message");
                    vec![]
                }
            },
            Some(Ok(Message::Binary(data))) => {
                self.log_frame(data).await;
                vec![]
            }
            Some(Ok(_)) => vec![],
        };
        send_all(socket, replies).await.map_err(|_| "send failed")
    }

    /// Send the runner jobs while it has free slots.
    async fn dispatch(&mut self, socket: &mut WebSocket) -> Result<(), &'static str> {
        let began = Instant::now();
        while self.free.any() && self.revoked.is_empty() {
            if began.elapsed() > DISPATCH_FOR {
                self.more = true;
                return Ok(());
            }
            let db = &self.state.db;
            let runner = match forgust_db::ci::runner(db, self.runner).await {
                Ok(Some(r)) => r,
                Ok(None) => return Err("runner deleted"),
                Err(e) => {
                    tracing::warn!(runner = self.runner, error = %e, "dispatch: runner not read");
                    return Ok(());
                }
            };
            if runner.paused {
                return Ok(());
            }
            let (build, token) = match claim_with_token(&self.state, &runner, self.free).await {
                Ok(Some(c)) => c,
                Ok(None) => return Ok(()),
                Err(e) => {
                    tracing::warn!(runner = self.runner, error = %e, "dispatch: no job claimed");
                    return Ok(());
                }
            };
            // refused before its secrets are read
            let planned = workflows::planned_job(&build);
            let images = planned.iter().flat_map(|j| j.image.iter().chain(j.services.iter().map(|s| &s.image)));
            let job = match supported(images, &self.features) {
                Ok(()) => workflows::runner_job(&self.state, &runner, &build, &token, self.via.as_deref()).await,
                Err(problem) => Err(problem.into()),
            };
            let job = match job {
                Ok(j) => j,
                Err(e) => {
                    // never at the head of the queue for good
                    match e.downcast_ref::<workflows::JobProblem>() {
                        Some(problem) => {
                            let line = format!("\x1b[31;1mERROR: {problem}\x1b[0m\n");
                            if let Err(e) = crate::ci::trace::append(&self.state, build.id, 0, line.as_bytes(), |_| true).await {
                                tracing::warn!(job = build.id, error = %e, "why the job failed not logged");
                            }
                        }
                        None => tracing::error!(job = build.id, error = ?e, "a workflow job could not be prepared; failing it"),
                    }
                    if let Err(e) = pipeline::finish_job(&self.state, build.id, "failed", Some("unknown_failure"), None).await {
                        tracing::warn!(job = build.id, error = %e, "job not failed");
                    }
                    continue;
                }
            };
            let host = job.image.is_none();
            let offered = Offered { at: Instant::now(), project_id: build.project_id, pipeline_id: build.pipeline_id, host };
            if send(socket, &ServerMsg::Assign { job: Box::new(job) }).await.is_err() {
                self.requeue(build.id, &offered).await;
                return Err("send failed");
            }
            tracing::info!(runner = self.runner, job = build.id, host, "job assigned");
            self.free.take(host);
            self.offered.insert(build.id, offered);
            if let Err(e) = started(&self.state, &build).await {
                tracing::warn!(job = build.id, error = %e, "job start not announced");
            }
        }
        Ok(())
    }

    /// A job the runner won't run (or never answered for) goes back to the queue.
    async fn requeue(&self, id: i64, o: &Offered) {
        let back = async {
            let mut tx = self.state.db.begin().await?;
            let back = forgust_db::ci::requeue(&mut tx, id).await?;
            tx.commit().await?;
            anyhow::Ok(back)
        }
        .await;
        match back {
            Ok(true) => {
                // the open pages take back its start, and the time they count since
                let (project_id, pipeline_id) = (o.project_id, o.pipeline_id);
                self.state.events.publish(Event::Job { project_id, pipeline_id, job_id: id, status: "pending".into(), trace_size: 0 });
                self.state.events.publish(Event::JobsQueued { project_id });
                if let Err(e) = pipeline::process(&self.state, o.pipeline_id).await {
                    tracing::warn!(job = id, error = %e, "pipeline not updated after a requeue");
                }
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(job = id, error = %e, "job not requeued"),
        }
    }

    /// Whether `job` is one this runner holds.
    async fn holds(&self, job: JobId) -> Option<Build> {
        holds(&self.state, self.runner, job).await
    }

    /// A control message after the handshake; returns the answers.
    async fn handle(&mut self, msg: RunnerMsg) -> Vec<ServerMsg> {
        let db = &self.state.db;
        match msg {
            RunnerMsg::Heartbeat { cache, host } => {
                if let Err(e) = forgust_db::ci::runner_heard(db, self.runner, resources(host).as_ref()).await {
                    tracing::warn!(error = %e, runner = self.runner, "recording a heartbeat");
                }
                if let Err(e) = forgust_db::ci::touch_runner_builds(db, self.runner).await {
                    tracing::warn!(error = %e, runner = self.runner, "keeping a runner's jobs alive");
                }
                if let Some(mut c) = cache {
                    c.projects.truncate(MAX_CACHE_PROJECTS);
                    if self.cache.as_ref() == Some(&c) {
                        return vec![];
                    }
                    match forgust_db::ci::machine_cache(db, self.runner, &serde_json::to_value(&c).unwrap_or_default()).await {
                        Ok(()) => self.cache = Some(c),
                        Err(e) => tracing::warn!(error = %e, runner = self.runner, "recording a runner's caches"),
                    }
                }
                vec![]
            }
            RunnerMsg::Resume { jobs } => vec![self.resume(jobs).await],
            RunnerMsg::Capacity { executors } => {
                if let Ok(v) = serde_json::to_value(&executors)
                    && let Err(e) = forgust_db::ci::machine_capacity(db, self.runner, &v).await
                {
                    tracing::warn!(runner = self.runner, error = %e, "recording a Forgust runner's capacity");
                }
                self.free = Free::of(&executors, self.offered.values().map(|o| o.host));
                self.look = true;
                vec![]
            }
            RunnerMsg::Accept { job } => {
                if self.offered.remove(&job.0).is_some() {
                    let _ = forgust_db::ci::touch_build(db, job.0).await;
                    vec![]
                } else {
                    // too late: back in the queue, maybe on another runner already
                    tracing::info!(runner = self.runner, job = job.0, "late accept: canceled");
                    vec![ServerMsg::Cancel { job }]
                }
            }
            RunnerMsg::Reject { job, reason } => {
                if self.revoked.remove(&job.0) {
                    self.look = true;
                }
                if let Some(o) = self.offered.remove(&job.0) {
                    tracing::info!(runner = self.runner, job = job.0, %reason, "job rejected");
                    self.requeue(job.0, &o).await;
                }
                // nothing more until the runner says it has room again
                self.free = Free::default();
                vec![]
            }
            RunnerMsg::Phase { job, phase, at_unix_ms } => {
                if let Some(b) = self.holds(job).await {
                    let mut v = serde_json::to_value(&phase).unwrap_or_default();
                    if let Some(o) = v.as_object_mut() {
                        o.insert("at".into(), at_unix_ms.into());
                    }
                    match forgust_db::ci::add_build_phase(db, job.0, &v).await {
                        Ok(()) => self.state.events.publish(Event::JobPhase { project_id: b.project_id, job_id: b.id }),
                        Err(e) => tracing::warn!(job = job.0, "recording a phase: {e}"),
                    }
                }
                vec![]
            }
            RunnerMsg::Transfer { job, report } => {
                if self.holds(job).await.is_some() {
                    let t = forgust_db::ci_caches::NewTransfer {
                        step: &report.step,
                        kind: report.kind.as_str(),
                        cache_key: report.key.as_deref(),
                        outcome: report.outcome.as_str(),
                        bytes: db_count(report.bytes),
                        files: db_count(report.files),
                    };
                    if let Err(e) = forgust_db::ci_caches::add_transfer(db, job.0, t).await {
                        tracing::warn!(job = job.0, "recording a transfer: {e}");
                    }
                }
                vec![]
            }
            RunnerMsg::ActionPinned { job, reference, digest } => {
                // what a runner says is shown on the job page: kept within reason
                let sane = reference.len() <= crate::ci::actions::MAX_REFERENCE
                    && !reference.contains(char::is_control)
                    && forgust_oci::valid_digest(&digest);
                if sane && let Some(b) = self.holds(job).await {
                    let max = forgust_runner_protocol::job::MAX_FUNCTIONS as i64;
                    match forgust_db::ci_actions::add(db, job.0, &reference, &digest, None, max).await {
                        Ok(true) => {
                            crate::ci::actions::record_uses(&self.state, b.project_id, true, [(&*reference, &*digest)]).await;
                        }
                        Ok(false) => {}
                        Err(e) => tracing::warn!(job = job.0, "recording a function's pin: {e}"),
                    }
                }
                vec![]
            }
            RunnerMsg::Finished(f) => {
                // taken back before: it may be given to this runner again, a
                // run this end isn't of
                if self.revoked.remove(&f.job.0) {
                    self.look = true;
                    return vec![ServerMsg::Recorded { job: f.job }];
                }
                // its slot comes back with the runner's `Capacity`, not here: the
                // runner may hold it a while longer (removing the job's environment)
                self.offered.remove(&f.job.0);
                self.cancels.remove(&f.job.0);
                // answered once it's recorded, after its log
                self.logs.end(f);
                vec![]
            }
            RunnerMsg::Hello(_) | RunnerMsg::Authenticate { .. } => {
                tracing::debug!(runner = self.runner, "handshake message after the handshake: ignored");
                vec![]
            }
        }
    }

    async fn resume(&mut self, jobs: Vec<ResumeJob>) -> ServerMsg {
        let mut out = Vec::with_capacity(jobs.len());
        for j in jobs {
            let (action, offset) = match self.holds(j.job).await {
                Some(b) if b.status == "running" || b.status == "canceling" => {
                    let _ = forgust_db::ci::touch_build(&self.state.db, b.id).await;
                    if b.status == "canceling" {
                        self.cancels.insert(b.id);
                        (ResumeAction::Cancel, b.trace_size)
                    } else {
                        (ResumeAction::Continue, b.trace_size)
                    }
                }
                // finished, or failed after the grace period: the runner drops it
                _ => (ResumeAction::Abandon, 0),
            };
            tracing::info!(runner = self.runner, job = j.job.0, ?action, "job resumed");
            out.push(ResumedJob { job: j.job, action, log_offset: offset.max(0) as u64 });
        }
        ServerMsg::Resumed { jobs: out }
    }

    /// A binary frame: a piece of a job's log, written apart from this loop.
    async fn log_frame(&mut self, bytes: Bytes) {
        match frame::decode(&bytes) {
            Ok(f) if self.revoked.contains(&f.job.0) => {}
            Ok(f) => self.logs.write(f.job.0, f.offset, bytes.slice_ref(f.data)).await,
            Err(e) => tracing::debug!(runner = self.runner, error = %e, "ignoring a binary frame"),
        }
    }

    /// Every tick: assignments never answered, and cancels to send (when a
    /// job was canceled, and now and then in case the event was missed).
    async fn on_tick(&mut self) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        let late: Vec<i64> = self.offered.iter().filter(|(_, o)| o.at.elapsed() > ACCEPT_TIMEOUT).map(|(id, _)| *id).collect();
        for id in late {
            if let Some(o) = self.offered.remove(&id) {
                tracing::info!(runner = self.runner, job = id, "no answer to the assignment: back in the queue");
                self.requeue(id, &o).await;
                self.free = Free::default();
                // should the runner accept it after all, it must not run it
                self.revoked.insert(id);
                out.push(ServerMsg::Cancel { job: JobId(id) });
            }
        }
        if !std::mem::take(&mut self.check_cancels) {
            return out;
        }
        match forgust_db::ci::canceling_of_runner(&self.state.db, self.runner).await {
            Ok(ids) => out.extend(ids.into_iter().filter(|id| self.cancels.insert(*id)).map(|id| ServerMsg::Cancel { job: JobId(id) })),
            Err(e) => tracing::warn!(runner = self.runner, error = %e, "cancels not looked up"),
        }
        out
    }
}

/// Whether `job` is one `runner` holds.
pub(super) async fn holds(state: &AppState, runner: i64, job: JobId) -> Option<Build> {
    forgust_db::ci::build(&state.db, job.0).await.ok().flatten().filter(|b| b.runner_id == Some(runner))
}

/// Record the end of a job of `runner`, its log stored.
pub(super) async fn finished(state: &AppState, runner: i64, f: Finished) {
    let Some(b) = holds(state, runner, f.job).await else {
        tracing::debug!(runner, job = f.job.0, "finished: not a job of this runner");
        return;
    };
    if f.log_offset > b.trace_size.max(0) as u64 {
        tracing::warn!(job = b.id, have = b.trace_size, sent = f.log_offset, "job finished with part of its log missing");
    }
    // before its end is recorded: the jobs that need it are handed out then
    if !f.outputs.is_empty()
        && let Err(e) = forgust_db::ci::set_build_outputs(&state.db, b.id, &crate::ci::workflows::bounded_outputs(f.outputs)).await
    {
        tracing::warn!(job = b.id, error = %e, "job outputs not kept");
    }
    let reason = |r: FailureReason| serde_json::to_value(r).ok().and_then(|v| v.as_str().map(str::to_owned));
    let (status, why) = match f.outcome {
        Outcome::Success => ("success", None),
        Outcome::Failed => ("failed", reason(f.failure_reason.unwrap_or(FailureReason::ScriptFailure))),
        // canceled on the server's request ends canceled (finish_job); otherwise the runner stopped it
        Outcome::Canceled => ("failed", Some("runner_interrupted".to_owned())),
    };
    match pipeline::finish_job(state, b.id, status, why.as_deref(), f.exit_code).await {
        Ok(s) => tracing::info!(runner, job = b.id, status = %s, "job finished"),
        // not acknowledged would be better, but the stale-job sweep ends it if this keeps failing
        Err(e) => tracing::warn!(job = b.id, error = %e, "job end not recorded"),
    }
}

/// Hello, challenge, signature, welcome.
async fn handshake(state: &AppState, socket: &mut WebSocket, ip: &str, over_tls: bool) -> Result<Admitted, (RefuseReason, String)> {
    let protocol = |m: &str| (RefuseReason::Protocol, m.to_owned());
    let hello = match recv(socket).await {
        Some(RunnerMsg::Hello(h)) => h,
        _ => return Err(protocol("expected hello")),
    };
    if hello.protocol != PROTOCOL_VERSION {
        return Err((RefuseReason::UnsupportedVersion, format!("this server speaks protocol {PROTOCOL_VERSION}")));
    }
    if RunnerRelease::of(&hello.runner_version) == RunnerRelease::Unsupported {
        return Err((
            RefuseReason::UnsupportedVersion,
            format!("runner {} is not supported by Forgust {}: use the runner of the same release", hello.runner_version, VERSION),
        ));
    }
    let unauthorized = || (RefuseReason::Unauthorized, "unknown runner or wrong key".to_owned());
    let key = match forgust_db::ci::forgust_runner_key(&state.db, hello.runner_id).await {
        Ok(Some(k)) => k,
        Ok(None) => return Err(unauthorized()),
        Err(e) => {
            tracing::error!(error = %e, "reading a Forgust runner's key");
            return Err((RefuseReason::Unavailable, "internal error".into()));
        }
    };

    let nonce: [u8; NONCE_LEN] = rand::random();
    send(socket, &ServerMsg::Challenge { nonce: hex::encode(nonce) }).await.map_err(|_| protocol("send failed"))?;
    let (signature, upgrade) = match recv(socket).await {
        Some(RunnerMsg::Authenticate { signature, upgrade }) => (signature, upgrade),
        _ => return Err(protocol("expected the challenge's signature")),
    };
    let urls = std::iter::once(state.cfg.server.external_url.as_str()).chain(state.cfg.ci.runner_urls.iter().map(String::as_str));
    let tls_url = state.cfg.runner_tls_url();
    let urls = urls.chain(std::iter::once(tls_url.as_str()));
    let ed25519 = <[u8; 32]>::try_from(key.as_slice()).ok();
    let (url, new_key) = match (&ed25519, &upgrade) {
        (None, _) => (verify(urls, hello.runner_id, &nonce, &key, &signature), None),
        (Some(old), Some(up)) => match verify_upgrade(urls, hello.runner_id, &nonce, old, up, &signature) {
            Some((url, new)) => (Some(url), Some(new)),
            None => (None, None),
        },
        (Some(_), None) => return Err((RefuseReason::UnsupportedVersion, too_old(&hello.runner_version))),
    };
    let Some(url) = url.map(normalize_url) else { return Err(unauthorized()) };
    if let Err(why) = check_way(url, &state.cfg.server.external_url, over_tls) {
        return Err((RefuseReason::Unauthorized, why));
    }
    if let Some(new) = new_key {
        match forgust_db::ci::upgrade_forgust_runner_key(&state.db, hello.runner_id, &key, &new).await {
            Ok(true) => tracing::info!(runner = hello.runner_id, "Forgust runner moved to its ML-DSA-65 key"),
            // changed meanwhile: it comes back, and is checked against what is there
            Ok(false) => return Err((RefuseReason::Unavailable, "this runner's key just changed".into())),
            Err(e) => {
                tracing::error!(error = %e, runner = hello.runner_id, "replacing a Forgust runner's key");
                return Err((RefuseReason::Unavailable, "internal error".into()));
            }
        }
    }
    let url = Some(url.to_owned());

    let welcome = Welcome {
        runner_id: hello.runner_id,
        server_version: VERSION.to_owned(),
        features: vec![],
        heartbeat_secs: state.cfg.ci.runner_heartbeat_secs.max(1),
        grace_secs: state.cfg.ci.runner_grace_secs,
    };

    let executors = hello.executors.iter().map(|e| executor_name(e.kind)).collect::<Vec<_>>().join(",");
    let info = forgust_db::ci::MachineInfo {
        version: &hello.runner_version,
        platform: &hello.platform.os,
        architecture: &hello.platform.arch,
        executor: &executors,
        ip_address: ip,
    };
    forgust_db::ci::touch_machine(&state.db, hello.runner_id, info).await.map_err(|e| {
        tracing::error!(error = %e, runner = hello.runner_id, "recording a Forgust runner's details");
        (RefuseReason::Unavailable, "internal error".to_owned())
    })?;
    send(socket, &ServerMsg::Welcome(welcome)).await.map_err(|_| protocol("send failed"))?;
    let free = Free::of(&hello.executors, std::iter::empty());
    let executors = serde_json::to_value(&hello.executors).unwrap_or_default();
    Ok(Admitted {
        runner: hello.runner_id,
        free,
        name: hello.name,
        executors,
        resources: resources(hello.host),
        url,
        features: hello.features,
    })
}

/// The URL, of those this server is reached at, whose challenge the signature
/// (ML-DSA-65) answers.
fn verify<'a>(urls: impl Iterator<Item = &'a str>, runner: i64, nonce: &[u8], key: &[u8], signature: &str) -> Option<&'a str> {
    let key = UnparsedPublicKey::new(&ML_DSA_65, key);
    let sig = hex::decode(signature).ok()?;
    { urls }.find(|url| key.verify(&challenge_payload(url, runner, nonce), &sig).is_ok())
}

/// The same for a runner still known by its Ed25519 key: that one signed the
/// new key, which signed the challenge. The new key comes with the URL.
fn verify_upgrade<'a>(
    urls: impl Iterator<Item = &'a str>,
    runner: i64,
    nonce: &[u8],
    old: &[u8; 32],
    up: &KeyUpgrade,
    signature: &str,
) -> Option<(&'a str, Vec<u8>)> {
    let new = ml_dsa_key(&up.public_key)?;
    let old = VerifyingKey::from_bytes(old).ok()?;
    let sig = Signature::from_slice(&hex::decode(&up.signature).ok()?).ok()?;
    let url = { urls }.find(|url| old.verify_strict(&upgrade_payload(url, runner, nonce, &new), &sig).is_ok())?;
    verify(std::iter::once(url), runner, nonce, &new, signature)?;
    Some((url, new))
}

/// `key`'s bytes, if it is a well-formed ML-DSA-65 key.
fn ml_dsa_key(key: &PublicKey) -> Option<Vec<u8>> {
    let raw = hex::decode(&key.key).ok().filter(|k| key.alg == KeyAlg::MlDsa65 && k.len() == ML_DSA_65_KEY_LEN)?;
    ParsedPublicKey::new(&ML_DSA_65, &raw).ok()?;
    Some(raw)
}

fn too_old(version: &str) -> String {
    format!("runner {version} is too old for Forgust {VERSION} (its key isn't post-quantum): use the runner of the same release")
}

/// Whether a runner may come by `url`, which it signed: never in clear, but
/// on this machine. Its word is enough, and all there is behind a proxy, where
/// every request comes in clear: only an honest runner is protected by this.
fn check_way(url: &str, external: &str, over_tls: bool) -> Result<(), String> {
    let in_clear = |u: &str| url::Url::parse(u).is_ok_and(|u| u.scheme() != "https" && !crate::oauth::is_loopback(&u));
    if in_clear(url) {
        return Err(format!(
            "{url} is plain http, which runners may not use: move this one to https with `forgust-runner trust` \
             (its URL and fingerprint are in the server's log at start)"
        ));
    }
    // through a proxy, jobs are given `external_url`
    if url.starts_with("https://") && !over_tls && in_clear(external) {
        return Err(format!("{url} is a proxy's, but server.external_url is plain http, and jobs would use it: set it to the https URL"));
    }
    Ok(())
}

/// Refuses a job that a runner without the feature it needs would run some other way.
fn supported<'a>(
    mut images: impl Iterator<Item = &'a forgust_runner_protocol::job::Image>,
    features: &[String],
) -> Result<(), workflows::JobProblem> {
    if images.any(|i| i.has_options()) && !features.iter().any(|f| f == FEATURE_IMAGE_OPTIONS) {
        return Err(workflows::JobProblem(
            "this runner is of an earlier release, without an image's `pull-policy` and `platform`: update it".into(),
        ));
    }
    Ok(())
}

/// How a runner's release stands next to this server's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunnerRelease {
    /// The server's, or a later patch of it.
    Current,
    /// An earlier patch of the server's minor release.
    Older,
    /// Of the minor release before: the server's next one refuses it.
    Expiring,
    /// The server refuses it.
    Unsupported,
}

impl RunnerRelease {
    /// Of a runner of `version`.
    pub fn of(version: &str) -> Self {
        Self::next_to(version, VERSION)
    }

    /// The support window: runners of the server's minor release and of the
    /// one before.
    fn next_to(runner: &str, server: &str) -> Self {
        let (Ok(r), Ok(s)) = (semver::Version::parse(runner), semver::Version::parse(server)) else {
            return Self::Unsupported;
        };
        if r.major != s.major {
            Self::Unsupported
        } else if r.minor == s.minor {
            if r.cmp_precedence(&s).is_lt() { Self::Older } else { Self::Current }
        } else if r.minor.checked_add(1) == Some(s.minor) {
            Self::Expiring
        } else {
            Self::Unsupported
        }
    }
}

fn executor_name(kind: forgust_runner_protocol::message::ExecutorKind) -> &'static str {
    use forgust_runner_protocol::message::ExecutorKind::*;
    match kind {
        Docker => "docker",
        MicroVm => "micro-vm",
        Kubernetes => "kubernetes",
        Host => "host",
    }
}

async fn recv(socket: &mut WebSocket) -> Option<RunnerMsg> {
    loop {
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, socket.recv()).await {
            Ok(Some(Ok(Message::Text(t)))) => return serde_json::from_str(&t).ok(),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            _ => return None,
        }
    }
}

/// Send `msgs` in order, stopping at the first failure.
async fn send_all(socket: &mut WebSocket, msgs: Vec<ServerMsg>) -> Result<(), axum::Error> {
    for m in &msgs {
        send(socket, m).await?;
    }
    Ok(())
}

async fn send(socket: &mut WebSocket, msg: &ServerMsg) -> Result<(), axum::Error> {
    socket.send(Message::Text(serde_json::to_string(msg).expect("messages serialize").into())).await
}

fn close(reason: &str) -> Message {
    // close reasons are limited to 123 bytes
    let reason: String = reason.chars().take(100).collect();
    Message::Close(Some(CloseFrame { code: axum::extract::ws::close_code::POLICY, reason: reason.into() }))
}

// ---------------------------------------------------------------- tokens and claims

/// A new runner token and its last four characters (shown to tell tokens apart).
pub fn new_runner_token() -> (String, String) {
    let token = crypto::random_token(crypto::prefix::RUNNER);
    let last4 = token[token.len() - 4..].to_string();
    (token, last4)
}

/// Replace a runner's token; returns the new one (shown once). The runner
/// is unregistered (see [`forgust_db::ci::set_runner_token`]).
pub async fn rotate_token(state: &AppState, runner_id: i64) -> anyhow::Result<String> {
    let (token, last4) = new_runner_token();
    forgust_db::ci::set_runner_token(&state.db, runner_id, &crypto::token_hash(&token), &last4).await?;
    Ok(token)
}

/// Claim a job for `runner` and give it a job token, in one short
/// transaction. A job with no user (jobs run as a person) is failed and the
/// next one looked at.
async fn claim_with_token(state: &AppState, runner: &Runner, free: Free) -> anyhow::Result<Option<(Build, String)>> {
    let (mut tx, mut build, user_id) = loop {
        let mut tx = state.db.begin().await?;
        let Some(build) = forgust_db::ci::claim(&mut tx, runner, free.image > 0, free.host > 0).await? else {
            // canceled jobs it found there are off the queue
            tx.commit().await?;
            return Ok(None);
        };
        if let Some(user_id) = build.user_id {
            break (tx, build, user_id);
        }
        // jobs run as a person (their token acts for them): none, no run
        forgust_db::ci::finish_running(&mut *tx, build.id, "failed", Some("runner_configuration_error"), None).await?;
        tx.commit().await?;
        pipeline::fail_fast(state, &build).await;
        pipeline::process(state, build.pipeline_id).await?;
    };
    if let Some(max) = runner.maximum_timeout_secs
        && build.timeout_secs > max
    {
        build.timeout_secs = max;
        forgust_db::ci::set_build_timeout(&mut *tx, build.id, max).await?;
    }
    let token = crypto::random_token(crypto::prefix::JOB);
    let expires = chrono::Utc::now() + chrono::Duration::seconds(build.timeout_secs as i64 + 3600);
    forgust_db::ci::create_build_token(&mut *tx, &crypto::token_hash(&token), build.project_id, user_id, build.id, expires).await?;
    tx.commit().await?;
    Ok(Some((build, token)))
}

/// A claimed job is on its way to a runner: tell whoever listens, and start
/// the pipeline if it is its first job.
async fn started(state: &AppState, build: &Build) -> anyhow::Result<()> {
    let Some(pipeline) = forgust_db::ci::pipeline(&state.db, build.pipeline_id).await? else { return Ok(()) };
    crate::ci::hooks::announce(state, build, "running").await;
    if pipeline.status != "running" {
        pipeline::process(state, pipeline.id).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runner_without_image_options_gets_no_job_that_uses_them() {
        use forgust_runner_protocol::job::Image;
        let plain = Image::new("alpine");
        let other = Image { platform: Some("linux/arm64".into()), ..Image::new("alpine") };
        let has = [FEATURE_IMAGE_OPTIONS.to_owned()];
        assert!(supported([&plain].into_iter(), &[]).is_ok());
        assert!(supported([&plain, &other].into_iter(), &has).is_ok());
        assert!(supported([&plain, &other].into_iter(), &[]).unwrap_err().to_string().contains("update it"));
    }

    #[test]
    fn an_offer_does_not_age_while_its_answer_waits_unread() {
        use std::time::{Duration, Instant};
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        // made 3 seconds before, and 1 second into a dispatch of 12
        assert_eq!(super::unread_since(at(0), at(3), at(15)), at(12));
        assert_eq!(super::unread_since(at(4), at(3), at(15)), at(15));
    }

    #[test]
    fn free_slots_are_counted_by_what_jobs_need() {
        use forgust_runner_protocol::message::{ExecutorInfo, ExecutorKind};
        let e = |kind, slots_free| ExecutorInfo { kind, slots_total: 4, slots_free, limits: None };
        let executors = [e(ExecutorKind::Docker, 3), e(ExecutorKind::Host, 1)];
        assert_eq!(Free::of(&executors, std::iter::empty()), Free { image: 3, host: 1 });
        // two image jobs and a host job offered since: never below zero
        assert_eq!(Free::of(&executors, [false, false, true, true].into_iter()), Free { image: 1, host: 0 });
        let docker_only = Free::of(&executors[..1], std::iter::empty());
        assert!(docker_only.any() && docker_only.host == 0);
        assert!(!Free::default().any());
        // a runner says what it likes
        let many =
            [e(ExecutorKind::Docker, u32::MAX), e(ExecutorKind::Docker, 2), e(ExecutorKind::Host, u32::MAX), e(ExecutorKind::Host, 1)];
        assert_eq!(Free::of(&many, std::iter::empty()), Free { image: u32::MAX, host: u32::MAX });
    }

    #[test]
    fn support_window() {
        use RunnerRelease as R;
        assert_eq!(R::next_to("0.11.2", "0.11.2"), R::Current);
        assert_eq!(R::next_to("0.11.3", "0.11.2"), R::Current);
        assert_eq!(R::next_to("0.11.0", "0.11.2"), R::Older);
        assert_eq!(R::next_to("0.10.4", "0.11.0"), R::Expiring);
        for refused in ["0.9.0", "0.12.0", "1.11.0", "garbage"] {
            assert_eq!(R::next_to(refused, "0.11.0"), R::Unsupported, "{refused}");
        }
        assert_eq!(R::next_to(&format!("1.{}.0", u64::MAX), "1.0.0"), R::Unsupported);
    }

    #[test]
    fn signature_must_match_a_known_url() {
        use aws_lc_rs::signature::{KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair};
        use ed25519_dalek::{Signer, SigningKey};
        let (sk, stranger) = (PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).unwrap(), PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).unwrap());
        let (nonce, other): ([u8; NONCE_LEN], [u8; NONCE_LEN]) = (rand::random(), rand::random());
        let sign = |sk: &PqdsaKeyPair, url: &str, runner| {
            let mut sig = vec![0; ML_DSA_65_SIGNING.signature_len()];
            sk.sign(&challenge_payload(url, runner, &nonce), &mut sig).unwrap();
            hex::encode(sig)
        };
        let pk = sk.public_key().as_ref();
        assert_eq!(pk.len(), ML_DSA_65_KEY_LEN);
        let urls = ["https://forge.example", "http://forgust:8080"];
        let of = |nonce: &[u8], runner, sig: &str| verify(urls.into_iter(), runner, nonce, pk, sig);
        assert_eq!(of(&nonce, 3, &sign(&sk, "http://forgust:8080/", 3)), Some("http://forgust:8080"));
        assert!(of(&nonce, 3, &sign(&sk, "https://evil.example", 3)).is_none());
        assert!(of(&nonce, 4, &sign(&sk, "https://forge.example", 3)).is_none());
        assert!(of(&other, 3, &sign(&sk, "https://forge.example", 3)).is_none());
        assert!(of(&nonce, 3, &sign(&stranger, "https://forge.example", 3)).is_none());
        assert!(of(&nonce, 3, "zz").is_none());

        // an Ed25519 runner's new key: signed by the old one, and held by who sends it
        let old = SigningKey::from_bytes(&[5; 32]);
        let up = |by: &SigningKey, url: &str| KeyUpgrade {
            public_key: PublicKey { alg: KeyAlg::MlDsa65, key: hex::encode(pk) },
            signature: hex::encode(by.sign(&upgrade_payload(url, 3, &nonce, pk)).to_bytes()),
        };
        let url = "https://forge.example";
        let known = old.verifying_key().to_bytes();
        let upgraded = |up: &KeyUpgrade, sig: &str| verify_upgrade(urls.into_iter(), 3, &nonce, &known, up, sig);
        assert_eq!(upgraded(&up(&old, url), &sign(&sk, url, 3)), Some((url, pk.to_vec())));
        assert!(upgraded(&up(&SigningKey::from_bytes(&[6; 32]), url), &sign(&sk, url, 3)).is_none());
        assert!(upgraded(&up(&old, url), &sign(&stranger, url, 3)).is_none());
        assert!(upgraded(&up(&old, url), &sign(&sk, urls[1], 3)).is_none());
    }

    #[test]
    fn no_runner_comes_in_clear() {
        let (https, http) = ("https://forge.example", "http://forge.example:8080");
        // a proxy's https, Forgust's own TLS, this machine
        assert!(check_way(https, https, false).is_ok());
        assert!(check_way("https://forge.example:8080", http, true).is_ok());
        assert!(check_way("http://127.0.0.1:8080", http, false).is_ok());
        assert!(check_way("http://localhost:8080", https, false).is_ok());
        assert!(check_way(http, http, false).unwrap_err().contains("forgust-runner trust"));
        assert!(check_way("http://forgust:8080", https, false).is_err());
        assert!(check_way("http://10.0.0.5:8080", https, true).is_err());
        assert!(check_way(https, http, false).unwrap_err().contains("external_url"));
    }
}
