//! The runner against a fake server: handshake, signature, a job it must
//! reject (no executor yet), heartbeats, drain, a permanent refusal, and
//! with a fake executor: resuming, cancels, and stopping.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_lc_rs::signature::{ML_DSA_65, UnparsedPublicKey};
use forgust_runner::config::{Config, Docker};
use forgust_runner::executor::{Cancel, Executor, JobResult, Log};
use forgust_runner::key::RunnerKey;
use forgust_runner_protocol::auth::{NONCE_LEN, challenge_payload};
use forgust_runner_protocol::job::{Image, Job, ProjectRef};
use forgust_runner_protocol::message::{ExecutorKind, FailureReason, Outcome, RefuseReason, ResumeAction, ResumeJob, ResumedJob, Welcome};
use forgust_runner_protocol::{JobId, RunnerMsg, ServerMsg};
use futures::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

struct Setup {
    _dir: tempfile::TempDir,
    cfg: Config,
    public_key: Vec<u8>,
    listener: TcpListener,
}

async fn setup() -> Setup {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let key = RunnerKey::generate().unwrap();
    key.save(&dir.path().join("runner.key")).unwrap();
    let public_key = hex::decode(key.public_key().key).unwrap();
    let cfg = Config {
        url: format!("http://{}/", listener.local_addr().unwrap()),
        ca_file: None,
        runner_id: 42,
        key_file: dir.path().join("runner.key"),
        name: "test".into(),
        docker: Docker { slots: 2, ..Docker::default() },
        shell: Default::default(),
        cache: Default::default(),
        git: Default::default(),
        node_dir: None,
    };
    Setup { _dir: dir, cfg, public_key, listener }
}

async fn send(ws: &mut Ws, m: &ServerMsg) {
    ws.send(Message::text(serde_json::to_string(m).unwrap())).await.unwrap();
}

async fn recv(ws: &mut Ws) -> RunnerMsg {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("runner went quiet") {
            Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).unwrap(),
            Some(Ok(_)) => continue,
            other => panic!("connection ended: {other:?}"),
        }
    }
}

/// Accept the runner, check its hello and its signature; returns the socket.
// the header callback's error type is tungstenite's, not ours to shrink
async fn accept(s: &Setup) -> Ws {
    let (tcp, _) = s.listener.accept().await.unwrap();
    let mut ws = tokio_tungstenite::accept_hdr_async(tcp, |req: &tokio_tungstenite::tungstenite::handshake::server::Request, resp| {
        assert_eq!(req.uri().path(), "/api/runner/v1/connect");
        Ok(resp)
    })
    .await
    .unwrap();
    let RunnerMsg::Hello(hello) = recv(&mut ws).await else { panic!("expected hello") };
    assert_eq!((hello.runner_id, hello.protocol), (42, 1));
    assert_eq!(hello.executors[0].slots_total, 2);
    let nonce = [7u8; NONCE_LEN];
    send(&mut ws, &ServerMsg::Challenge { nonce: hex::encode(nonce) }).await;
    let RunnerMsg::Authenticate { signature, upgrade: None } = recv(&mut ws).await else { panic!("expected a signature") };
    // the runner signs with the URL as configured, trailing slash or not
    let payload = challenge_payload(s.cfg.url.trim_end_matches('/'), 42, &nonce);
    let key = UnparsedPublicKey::new(&ML_DSA_65, &s.public_key);
    key.verify(&payload, &hex::decode(signature).unwrap()).expect("valid signature");
    ws
}

fn job(id: i64) -> Job {
    Job {
        id: JobId(id),
        name: "test".into(),
        pipeline_id: 1,
        project: ProjectRef { id: 1, path: "acme/app".into() },
        token: "t".into(),
        timeout_secs: 60,
        image: Some(Image::new("alpine")),
        services: vec![],
        env: vec![],
        runtime_env: vec![],
        steps: vec![],
        registry_credentials: vec![],
        own_registry: None,
        action_sources: vec![],
        outputs: vec![],
        needs: Default::default(),
    }
}

#[tokio::test]
async fn handshake_reject_heartbeat_drain() {
    let s = setup().await;
    let runner = tokio::spawn(forgust_runner::connection::run(s.cfg.clone(), std::future::pending()));

    let mut ws = accept(&s).await;
    let welcome = Welcome { runner_id: 42, server_version: "test".into(), features: vec![], heartbeat_secs: 1, grace_secs: 120 };
    send(&mut ws, &ServerMsg::Welcome(welcome)).await;
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(9)) }).await;
    assert!(matches!(recv(&mut ws).await, RunnerMsg::Reject { job: JobId(9), .. }));
    // an unknown message from a newer server is ignored
    ws.send(Message::text(r#"{"type":"from_the_future"}"#)).await.unwrap();
    assert_eq!(recv(&mut ws).await, RunnerMsg::Heartbeat { cache: None, host: None });
    send(&mut ws, &ServerMsg::Drain).await;

    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn reconnects_after_a_drop_and_stops_on_a_permanent_refusal() {
    let s = setup().await;
    let runner = tokio::spawn(forgust_runner::connection::run(s.cfg.clone(), std::future::pending()));

    // first connection: dropped right after the signature
    drop(accept(&s).await);
    // second: refused for good
    let mut ws = accept(&s).await;
    let refused = ServerMsg::Refused { reason: RefuseReason::Unauthorized, message: "runner revoked".into() };
    send(&mut ws, &refused).await;

    let err = tokio::time::timeout(Duration::from_secs(10), runner).await.unwrap().unwrap().unwrap_err();
    assert!(err.to_string().contains("runner revoked"), "{err}");
}

/// Runs each job until it is canceled (then cleans up for a moment) or
/// released; records what it was asked to do.
#[derive(Default)]
struct FakeExecutor {
    release: Arc<tokio::sync::Notify>,
    canceled: Arc<Mutex<Vec<JobId>>>,
    cleaned: Arc<Mutex<Vec<JobId>>>,
}

impl Executor for FakeExecutor {
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Docker
    }

    fn slots(&self) -> u32 {
        2
    }

    fn run(&self, job: Job, log: Log, mut cancel: Cancel) -> std::pin::Pin<Box<dyn Future<Output = JobResult> + Send>> {
        let (release, canceled, cleaned) = (self.release.clone(), self.canceled.clone(), self.cleaned.clone());
        Box::pin(async move {
            log.line("started");
            let result = tokio::select! {
                () = release.notified() => JobResult::success(),
                () = cancel.cancelled() => {
                    canceled.lock().unwrap().push(job.id);
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    JobResult::canceled()
                }
            };
            cleaned.lock().unwrap().push(job.id);
            result
        })
    }
}

/// The next message but heartbeats and capacity updates.
async fn recv_next(ws: &mut Ws) -> RunnerMsg {
    loop {
        match recv(ws).await {
            RunnerMsg::Heartbeat { .. } | RunnerMsg::Capacity { .. } => continue,
            m => return m,
        }
    }
}

fn welcome() -> ServerMsg {
    ServerMsg::Welcome(Welcome { runner_id: 42, server_version: "test".into(), features: vec![], heartbeat_secs: 60, grace_secs: 120 })
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn a_job_assigned_before_resumed_is_not_dropped() {
    let s = setup().await;
    let executor = Arc::new(FakeExecutor::default());
    let canceled = executor.canceled.clone();
    let runner = tokio::spawn(forgust_runner::connection::run_with(s.cfg.clone(), Some(executor.clone()), std::future::pending()));

    // job 1 runs, then the connection drops
    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(1)) }).await;
    assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(1) });
    drop(ws);

    // back: the runner resumes job 1, and the server dispatches job 2 before it answers
    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    let RunnerMsg::Resume { jobs } = recv_next(&mut ws).await else { panic!("expected resume") };
    assert_eq!(jobs.iter().map(|j: &ResumeJob| j.job).collect::<Vec<_>>(), vec![JobId(1)]);
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(2)) }).await;
    assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(2) });
    // the server doesn't know job 1 (any more): it goes; job 2 stays
    send(&mut ws, &ServerMsg::Resumed { jobs: vec![] }).await;
    until("job 1 to be canceled", || canceled.lock().unwrap().contains(&JobId(1))).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(*canceled.lock().unwrap(), vec![JobId(1)]);

    executor.release.notify_one();
    let RunnerMsg::Finished(f) = recv_next(&mut ws).await else { panic!("expected finished") };
    assert_eq!((f.job, f.outcome), (JobId(2), Outcome::Success));
    assert!(f.log_offset > 0, "its log went out too");
    send(&mut ws, &ServerMsg::Recorded { job: JobId(2) }).await;
    send(&mut ws, &ServerMsg::Drain).await;
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn an_abandoned_job_holds_its_id_until_it_has_cleaned_up() {
    let s = setup().await;
    let executor = Arc::new(FakeExecutor::default());
    let cleaned = executor.cleaned.clone();
    let runner = tokio::spawn(forgust_runner::connection::run_with(s.cfg.clone(), Some(executor.clone()), std::future::pending()));

    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(5)) }).await;
    assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(5) });
    drop(ws);

    // back too late: the server gave up on job 5 and queued it again
    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    let RunnerMsg::Resume { .. } = recv_next(&mut ws).await else { panic!("expected resume") };
    let abandon = ResumedJob { job: JobId(5), action: ResumeAction::Abandon, log_offset: 0 };
    send(&mut ws, &ServerMsg::Resumed { jobs: vec![abandon] }).await;
    // sent again while the old copy still cleans up: refused, so the two can't overlap
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(5)) }).await;
    assert!(matches!(recv_next(&mut ws).await, RunnerMsg::Reject { job: JobId(5), .. }));
    until("the old copy to clean up", || cleaned.lock().unwrap().contains(&JobId(5))).await;
    // then it runs, and only the new copy is reported
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(5)) }).await;
    assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(5) });
    executor.release.notify_one();
    let RunnerMsg::Finished(f) = recv_next(&mut ws).await else { panic!("expected finished") };
    assert_eq!((f.job, f.outcome), (JobId(5), Outcome::Success));
    send(&mut ws, &ServerMsg::Recorded { job: JobId(5) }).await;
    send(&mut ws, &ServerMsg::Drain).await;
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

/// Reports each job at once, then cleans up until released.
#[derive(Default)]
struct SlowCleanup {
    release: Arc<tokio::sync::Notify>,
    /// Gives the job's slot back before it cleans up.
    slot_first: bool,
}

impl Executor for SlowCleanup {
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Docker
    }

    fn slots(&self) -> u32 {
        2
    }

    fn run(&self, _job: Job, log: Log, _cancel: Cancel) -> std::pin::Pin<Box<dyn Future<Output = JobResult> + Send>> {
        let (release, slot_first) = (self.release.clone(), self.slot_first);
        Box::pin(async move {
            log.finished(JobResult::success());
            if slot_first {
                log.slot_free();
            }
            release.notified().await;
            JobResult::success()
        })
    }
}

/// Panics on every job.
struct Panics;

impl Executor for Panics {
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Docker
    }

    fn slots(&self) -> u32 {
        2
    }

    fn run(&self, _job: Job, _log: Log, _cancel: Cancel) -> std::pin::Pin<Box<dyn Future<Output = JobResult> + Send>> {
        Box::pin(async { panic!("a bug") })
    }
}

#[tokio::test]
async fn a_job_whose_executor_panics_fails_and_gives_its_slot_back() {
    let s = setup().await;
    let runner = tokio::spawn(forgust_runner::connection::run_with(s.cfg.clone(), Some(Arc::new(Panics)), std::future::pending()));
    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    // more jobs than its two slots: each is given back
    for id in [1, 2, 3] {
        send(&mut ws, &ServerMsg::Assign { job: Box::new(job(id)) }).await;
        assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(id) });
        let RunnerMsg::Finished(f) = recv_next(&mut ws).await else { panic!("expected finished") };
        assert_eq!((f.job, f.outcome, f.failure_reason), (JobId(id), Outcome::Failed, Some(FailureReason::RunnerSystemFailure)));
        assert!(f.log_offset > 0, "its log says so");
        send(&mut ws, &ServerMsg::Recorded { job: JobId(id) }).await;
    }
    send(&mut ws, &ServerMsg::Drain).await;
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

/// The free slots of the next capacity update.
async fn free_slots(ws: &mut Ws) -> u32 {
    loop {
        if let RunnerMsg::Capacity { executors } = recv(ws).await {
            return executors.iter().map(|e| e.slots_free).sum();
        }
    }
}

#[tokio::test]
async fn a_job_reported_before_its_cleanup_holds_its_slot_and_id_until_then() {
    let s = setup().await;
    let executor = Arc::new(SlowCleanup::default());
    let runner = tokio::spawn(forgust_runner::connection::run_with(s.cfg.clone(), Some(executor.clone()), std::future::pending()));

    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(7)) }).await;
    assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(7) });
    // reported before its environment is gone
    let RunnerMsg::Finished(f) = recv_next(&mut ws).await else { panic!("expected finished") };
    assert_eq!((f.job, f.outcome), (JobId(7), Outcome::Success));
    send(&mut ws, &ServerMsg::Recorded { job: JobId(7) }).await;
    // its slot and its id are still taken: the same job sent again is refused
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(7)) }).await;
    assert!(matches!(recv_next(&mut ws).await, RunnerMsg::Reject { job: JobId(7), .. }));
    // cleaned up: the slot is free again, and the server hears it
    executor.release.notify_one();
    assert_eq!(free_slots(&mut ws).await, 2);
    send(&mut ws, &ServerMsg::Drain).await;
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

/// The slot goes to another job while the first is cleaned up after, whose
/// id is still taken; no more than a slot's worth each wait for that, and a
/// drained runner stops once all are done.
#[tokio::test]
async fn a_slot_given_back_early_runs_another_job_during_the_cleanup() {
    let s = setup().await;
    let executor = Arc::new(SlowCleanup { slot_first: true, ..Default::default() });
    let mut runner = tokio::spawn(forgust_runner::connection::run_with(s.cfg.clone(), Some(executor.clone()), std::future::pending()));

    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    // two slots: a third job and a fourth run while the first are cleaned up after
    for (id, free) in [(7, 2), (8, 2), (9, 1), (10, 0)] {
        send(&mut ws, &ServerMsg::Assign { job: Box::new(job(id)) }).await;
        assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(id) });
        let (mut reported, mut slots) = (false, None);
        while !reported || slots != Some(free) {
            match recv(&mut ws).await {
                RunnerMsg::Capacity { executors } => slots = Some(executors[0].slots_free),
                RunnerMsg::Finished(f) => reported = f.job == JobId(id),
                other => panic!("{other:?}"),
            }
        }
        send(&mut ws, &ServerMsg::Recorded { job: JobId(id) }).await;
    }
    for id in [7, 11] {
        send(&mut ws, &ServerMsg::Assign { job: Box::new(job(id)) }).await;
        assert!(matches!(recv_next(&mut ws).await, RunnerMsg::Reject { job, .. } if job == JobId(id)));
    }
    executor.release.notify_one();
    assert_eq!(free_slots(&mut ws).await, 1);
    // told again though as many are free: a rejected job may come back
    executor.release.notify_one();
    assert_eq!(free_slots(&mut ws).await, 2);
    executor.release.notify_one();
    assert_eq!(free_slots(&mut ws).await, 2);
    send(&mut ws, &ServerMsg::Drain).await;
    assert!(tokio::time::timeout(Duration::from_millis(300), &mut runner).await.is_err(), "one is still being cleaned up after");
    executor.release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn a_cancel_stops_a_job_just_accepted_and_one_for_an_unknown_job_is_ignored() {
    let s = setup().await;
    let executor = Arc::new(FakeExecutor::default());
    let canceled = executor.canceled.clone();
    let runner = tokio::spawn(forgust_runner::connection::run_with(s.cfg.clone(), Some(executor), std::future::pending()));

    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    send(&mut ws, &ServerMsg::Cancel { job: JobId(77) }).await;
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(3)) }).await;
    assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(3) });
    // the server gave up waiting for that accept
    send(&mut ws, &ServerMsg::Cancel { job: JobId(3) }).await;
    let RunnerMsg::Finished(f) = recv_next(&mut ws).await else { panic!("expected finished") };
    assert_eq!((f.job, f.outcome), (JobId(3), Outcome::Canceled));
    assert_eq!(*canceled.lock().unwrap(), vec![JobId(3)]);
    send(&mut ws, &ServerMsg::Recorded { job: JobId(3) }).await;
    send(&mut ws, &ServerMsg::Drain).await;
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn stopping_waits_for_jobs_to_clean_up() {
    let s = setup().await;
    let executor = Arc::new(FakeExecutor::default());
    let cleaned = executor.cleaned.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(s.cfg.clone(), Some(executor), async {
        let _ = stopped.await;
    }));

    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(4)) }).await;
    assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(4) });
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
    // canceled, and its cleanup over, before the runner returned
    assert_eq!(*cleaned.lock().unwrap(), vec![JobId(4)]);
}

#[tokio::test]
async fn draining_finishes_the_running_jobs_then_stops() {
    let s = setup().await;
    let executor = Arc::new(FakeExecutor::default());
    let (canceled, cleaned) = (executor.canceled.clone(), executor.cleaned.clone());
    let (drain, drained) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_until(
        s.cfg.clone(),
        vec![executor.clone()],
        async {
            let _ = drained.await;
        },
        std::future::pending(),
    ));

    let mut ws = accept(&s).await;
    send(&mut ws, &welcome()).await;
    send(&mut ws, &ServerMsg::Assign { job: Box::new(job(6)) }).await;
    assert_eq!(recv_next(&mut ws).await, RunnerMsg::Accept { job: JobId(6) });

    // the first signal: no free slot from now on, the job goes on
    drain.send(()).unwrap();
    loop {
        match recv(&mut ws).await {
            RunnerMsg::Capacity { executors } if executors.iter().all(|e| e.slots_free == 0) => break,
            _ => continue,
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!runner.is_finished(), "still running its job");
    assert!(canceled.lock().unwrap().is_empty());

    // it ends; once the server has it, the runner stops
    executor.release.notify_one();
    let RunnerMsg::Finished(f) = recv_next(&mut ws).await else { panic!("expected finished") };
    assert_eq!((f.job, f.outcome), (JobId(6), Outcome::Success));
    send(&mut ws, &ServerMsg::Recorded { job: JobId(6) }).await;
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
    assert_eq!((canceled.lock().unwrap().len(), cleaned.lock().unwrap().clone()), (0, vec![JobId(6)]));
}
