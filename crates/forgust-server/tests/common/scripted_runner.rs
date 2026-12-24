//! A Forgust runner whose jobs the test plays: the real runner's connection
//! (registration, signed challenge, push dispatch), with an executor that
//! hands each job to the test, which uploads what it wants through the
//! transfer API with the job's token and then says how it ended.

use std::sync::Arc;
use std::time::Duration;

use forgust_runner::executor::{Cancel, Executor, JobResult, Log};
use forgust_runner_protocol::job::{EnvVar, Job};
use forgust_runner_protocol::message::{ExecutorKind, FailureReason};
use forgust_runner_protocol::transfer::{JOB_TOKEN_HEADER, UploadTicket};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use super::{TestServer, eventually};

/// How a played job ends.
pub enum Outcome {
    Success,
    Failed,
    /// Its script failed with this exit code.
    ExitCode(i32),
}

/// A job the runner was given, running until [`RunningJob::finish`].
pub struct RunningJob {
    pub job: Job,
    log: Log,
    base: String,
    done: oneshot::Sender<(Outcome, std::collections::BTreeMap<String, String>)>,
}

impl RunningJob {
    /// The job's variable `name` (the last one given wins, as in a shell).
    pub fn var(&self, name: &str) -> Option<&EnvVar> {
        self.job.env.iter().rev().find(|e| e.name == name)
    }

    /// Write a line to the job's log.
    pub fn line(&self, text: &str) {
        self.log.line(text);
    }

    /// The value of the job's variable `name`.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.var(name).map(|e| e.value.as_str())
    }

    /// [`Self::value`], owned.
    pub fn get(&self, name: &str) -> Option<String> {
        self.value(name).map(str::to_owned)
    }

    /// Whether the job's variable `name` is masked.
    pub fn masked(&self, name: &str) -> bool {
        self.var(name).is_some_and(|v| v.masked)
    }

    /// The job's checkout, if it has one.
    pub fn checkout(&self) -> Option<&forgust_runner_protocol::job::Checkout> {
        self.job.steps.iter().find_map(|s| match &s.kind {
            forgust_runner_protocol::job::StepKind::Checkout(c) => Some(c),
            _ => None,
        })
    }

    /// The cache the job restores, if any.
    pub fn cache(&self) -> Option<&forgust_runner_protocol::job::Cache> {
        self.job.steps.iter().find_map(|s| match &s.kind {
            forgust_runner_protocol::job::StepKind::RestoreCache(c) => Some(c),
            _ => None,
        })
    }

    /// Upload `uploads` (each must be kept), end the job with `outcome`, and
    /// wait until the server is done with it ([`job_settled`]).
    pub async fn complete(self, srv: &TestServer, uploads: &[(&str, &[u8])], outcome: Outcome) {
        let id = self.job.id.0;
        for (file_type, data) in uploads {
            assert_eq!(self.upload(file_type, data).await, 201, "{file_type}");
        }
        self.finish(outcome);
        job_settled(srv, id).await;
    }

    /// Upload a report of `file_type` (gzipped here, as the runner does), or
    /// the `archive` (a zip, as it is): the server's answer to the last call.
    pub async fn upload(&self, file_type: &str, data: &[u8]) -> u16 {
        use std::io::Write as _;
        let (format, body) = if file_type == "archive" {
            ("zip", data.to_vec())
        } else {
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gz.write_all(data).unwrap();
            ("gzip", gz.finish().unwrap())
        };
        self.upload_with(file_type, format, body, None).await.0
    }

    /// Upload an artifact of `file_type` as the runner does, `body` as it is
    /// in `format` (`gzip`: members one after the other, or a `zip`), kept for
    /// `expire_in` if given: the status and body of the server's last answer.
    pub async fn upload_with(&self, file_type: &str, format: &str, body: Vec<u8>, expire_in: Option<&str>) -> (u16, String) {
        let http = reqwest::Client::new();
        let url = |rest: &str| format!("{}/api/runner/v1/jobs/{}/{rest}", self.base, self.job.id);
        let mut req = json!({
            "kind": "artifact",
            "file_type": file_type,
            "file_format": format,
            "filename": forgust_runner_protocol::job::report_file_name(file_type),
            "size": body.len(),
        });
        if let Some(e) = expire_in {
            req["expire_in"] = json!(e);
        }
        let r = http.post(url("uploads")).header(JOB_TOKEN_HEADER, &self.job.token).json(&req).send().await.unwrap();
        // 201 and a ticket: send the bytes; anything else is the answer
        if r.status() != 201 {
            return (r.status().as_u16(), r.text().await.unwrap_or_default());
        }
        let t: UploadTicket = r.json().await.unwrap();
        let r = http.put(format!("{}{}", self.base, t.url)).header(JOB_TOKEN_HEADER, &self.job.token).body(body).send().await.unwrap();
        assert_eq!(r.status(), 204, "the upload's bytes");
        let r = http.post(url(&format!("uploads/{}/done", t.id))).header(JOB_TOKEN_HEADER, &self.job.token).send().await.unwrap();
        (r.status().as_u16(), r.text().await.unwrap_or_default())
    }

    /// Whether the server canceled the job since it was given (a run given up).
    pub async fn canceled(&self, srv: &TestServer) -> bool {
        canceled(&srv.state.db, self.job.id.0).await
    }

    /// The job ends: the runner reports it.
    pub fn finish(self, outcome: Outcome) {
        let _ = self.done.send((outcome, Default::default()));
    }

    /// The job ends with these outputs (what its `outputs:` gave).
    pub fn finish_with_outputs(self, outcome: Outcome, outputs: &[(&str, &str)]) {
        let outputs = outputs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let _ = self.done.send((outcome, outputs));
    }
}

/// Whether the server canceled job `id` (or is canceling it).
async fn canceled(db: &sqlx::PgPool, id: i64) -> bool {
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM ci_builds WHERE id = $1").bind(id).fetch_optional(db).await.unwrap();
    matches!(status.as_deref(), Some("canceling" | "canceled"))
}

/// Hands each job to the test, then waits for its outcome (or a cancel).
struct Scripted {
    jobs: mpsc::UnboundedSender<RunningJob>,
    base: String,
}

/// The jobs scripted runners were given, and those whose end the server
/// recorded (its `Recorded` came: the pipeline has moved on), by server.
static GIVEN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<(String, i64)>>> = std::sync::LazyLock::new(Default::default);
static RECORDED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<(String, i64)>>> =
    std::sync::LazyLock::new(Default::default);

impl Executor for Scripted {
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Docker
    }

    fn recorded(&self, job: forgust_runner_protocol::job::JobId) {
        RECORDED.lock().unwrap().insert((self.base.clone(), job.0));
    }

    fn slots(&self) -> u32 {
        4
    }

    fn run(&self, job: Job, log: Log, mut cancel: Cancel) -> std::pin::Pin<Box<dyn std::future::Future<Output = JobResult> + Send>> {
        let (done, outcome) = oneshot::channel();
        let key = (self.base.clone(), job.id.0);
        // an earlier test's server may have had this port, and a job of the same id
        RECORDED.lock().unwrap().remove(&key);
        GIVEN.lock().unwrap().insert(key);
        let sent = self.jobs.send(RunningJob { job, log, base: self.base.clone(), done });
        Box::pin(async move {
            if sent.is_err() {
                return JobResult::failed(FailureReason::RunnerSystemFailure, None);
            }
            tokio::select! {
                o = outcome => match o {
                    Ok((Outcome::Success, outputs)) => JobResult { outputs, ..JobResult::success() },
                    Ok((Outcome::Failed, outputs)) => JobResult { outputs, ..JobResult::failed(FailureReason::ScriptFailure, Some(1)) },
                    Ok((Outcome::ExitCode(code), outputs)) => {
                        JobResult { outputs, ..JobResult::failed(FailureReason::ScriptFailure, Some(code)) }
                    }
                    Err(_) => JobResult::failed(FailureReason::RunnerSystemFailure, None),
                },
                () = cancel.cancelled() => JobResult::canceled(),
            }
        })
    }
}

/// A connected runner of the jobs' test.
pub struct ScriptedRunner {
    pub runner_id: i64,
    db: sqlx::PgPool,
    jobs: mpsc::UnboundedReceiver<RunningJob>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<RunnerTask>,
    _dir: tempfile::TempDir,
}

impl ScriptedRunner {
    /// Register a runner with its token (`fgrt-…`, from the UI or the
    /// admin's API), and wait until it's connected.
    pub async fn start(srv: &TestServer, runner_id: i64, token: &str) -> ScriptedRunner {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        forgust_runner::register::register(&cfg_path, &srv.base, token, None).await.unwrap();
        let (tx, jobs) = mpsc::unbounded_channel();
        let executor: Arc<dyn Executor> = Arc::new(Scripted { jobs: tx, base: srv.base.trim_end_matches('/').to_owned() });
        let cfg = forgust_runner::config::Config::load(&cfg_path).unwrap();
        let (stop, task) = connect(srv, runner_id, cfg, executor).await;
        ScriptedRunner { runner_id, db: srv.state.db.clone(), jobs, stop: Some(stop), task: Some(task), _dir: dir }
    }

    /// Connect the runner the API made (`r`: its `id` and `token`).
    pub async fn from_api(srv: &TestServer, r: &serde_json::Value) -> ScriptedRunner {
        ScriptedRunner::start(srv, r["id"].as_i64().unwrap(), r["token"].as_str().unwrap()).await
    }

    /// The next job given to this runner, within `wait`; one the server has
    /// canceled since (a run given up) is passed over: it ends canceled.
    pub async fn next_within(&mut self, wait: Duration) -> Option<RunningJob> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let job = tokio::time::timeout_at(deadline, self.jobs.recv()).await.ok().flatten()?;
            if !canceled(&self.db, job.job.id.0).await {
                return Some(job);
            }
        }
    }

    /// The next job given to this runner (panics after 20 s).
    pub async fn next(&mut self) -> RunningJob {
        self.next_within(Duration::from_secs(20)).await.expect("a job for the runner")
    }

    /// The next job that matches `pred`; the jobs given before it pass
    /// ([`RunningJob::complete`]). None when no job comes within `wait`.
    pub async fn next_where_within(
        &mut self,
        srv: &TestServer,
        wait: Duration,
        mut pred: impl FnMut(&RunningJob) -> bool,
    ) -> Option<RunningJob> {
        loop {
            let job = self.next_within(wait).await?;
            if pred(&job) {
                return Some(job);
            }
            job.complete(srv, &[], Outcome::Success).await;
        }
    }

    /// The next job that matches `pred`, the others passing (panics when no
    /// job comes for 20 s).
    pub async fn next_where(&mut self, srv: &TestServer, pred: impl FnMut(&RunningJob) -> bool) -> RunningJob {
        self.next_where_within(srv, Duration::from_secs(20), pred).await.expect("a matching job for the runner")
    }

    /// Whether the runner gets no job for a moment.
    pub async fn idle(&mut self) -> bool {
        self.next_within(Duration::from_millis(1500)).await.is_none()
    }

    /// Disconnect, once the jobs it holds are reported.
    pub async fn stop(mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.task.take() {
            tokio::time::timeout(Duration::from_secs(10), t).await.unwrap().unwrap().unwrap();
        }
    }
}

impl Drop for ScriptedRunner {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
    }
}

/// An instance runner made by the admin `admin` (with `tags`; untagged jobs
/// too when `untagged`), connected: what Forgust's own pipelines run on.
pub async fn instance_runner(srv: &TestServer, admin: &super::Client, tags: &[&str], untagged: bool) -> ScriptedRunner {
    let r = admin.ok_post("/api/v1/admin/runners", json!({ "description": "shared", "tags": tags, "run_untagged": untagged })).await;
    ScriptedRunner::from_api(srv, &r).await
}

/// A runner of `project` only, made by its owner, connected.
pub async fn project_runner_of(srv: &TestServer, owner: &super::Client, project: i64, tags: &[&str], untagged: bool) -> ScriptedRunner {
    let r = owner
        .ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": "mine", "tags": tags, "run_untagged": untagged }))
        .await;
    ScriptedRunner::from_api(srv, &r).await
}

/// The step agent, built static so it runs in any image (or
/// `FORGUST_TEST_AGENT`'s).
pub fn step_agent() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("FORGUST_TEST_AGENT") {
        return p.into();
    }
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    // a target dir of its own: the one of this `cargo test` is locked
    let target = root.join("target/agent-test");
    let triple = format!("{}-unknown-linux-gnu", std::env::consts::ARCH);
    let status = std::process::Command::new(env!("CARGO"))
        .current_dir(&root)
        .args(["rustc", "-q", "-p", "forgust-runner-agent", "--bin", "forgust-runner-agent", "--target", &triple, "--target-dir"])
        .arg(&target)
        .args(["--", "-C", "target-feature=+crt-static"])
        .status()
        .unwrap();
    assert!(status.success(), "building the agent");
    target.join(triple).join("debug/forgust-runner-agent")
}

/// The `forgust-runner` binary, built here (or `FORGUST_TEST_RUNNER`'s), to
/// run on its own: in a container of an image of this host's distribution
/// (it links its C library).
pub fn runner_binary() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("FORGUST_TEST_RUNNER") {
        return p.into();
    }
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    // a target dir of its own: the one of this `cargo test` is locked
    let target = root.join("target/runner-test");
    let status = std::process::Command::new(env!("CARGO"))
        .current_dir(&root)
        .args(["build", "-q", "-p", "forgust-runner", "--bin", "forgust-runner", "--target-dir"])
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success(), "building the runner");
    target.join("debug/forgust-runner")
}

/// The real Forgust runner with its Docker executor (the engine of
/// `DOCKER_HOST`), on the host's network so jobs reach the test's server;
/// stops when dropped. Only with `FORGUST_TEST_DOCKER` set.
pub struct DockerRunner {
    stop: Option<oneshot::Sender<()>>,
    _task: RunnerTask,
    _dir: tempfile::TempDir,
}

impl DockerRunner {
    pub async fn start(srv: &TestServer, runner_id: i64, token: &str) -> DockerRunner {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let mut cfg = forgust_runner::register::register(&cfg_path, &srv.base, token, None).await.unwrap();
        cfg.docker.agent = Some(tokio::task::spawn_blocking(step_agent).await.unwrap());
        cfg.docker.network_mode = Some(std::env::var("FORGUST_TEST_RUNNER_NETWORK").unwrap_or_else(|_| "host".into()));
        cfg.docker.pull_policy = forgust_runner::config::PullPolicy::IfNotPresent;
        cfg.save(&cfg_path).unwrap();
        let cfg = forgust_runner::config::Config::load(&cfg_path).unwrap();
        let executor: Arc<dyn Executor> = Arc::new(forgust_runner::docker::DockerExecutor::connect(&cfg).await.unwrap());
        let (stop, _task) = connect(srv, runner_id, cfg, executor).await;
        DockerRunner { stop: Some(stop), _task, _dir: dir }
    }
}

impl Drop for DockerRunner {
    fn drop(&mut self) {
        // its jobs canceled and cleaned up, as on a second SIGTERM
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
    }
}

/// The real Forgust runner with only its shell executor (jobs without an
/// image, on this host), as the test's own user: a real one switches to
/// `[shell] user`, which takes root. Its files in `dir`; stops when dropped.
pub struct ShellRunner {
    stop: Option<oneshot::Sender<()>>,
    _task: RunnerTask,
}

impl ShellRunner {
    pub async fn start(srv: &TestServer, runner_id: i64, token: &str, dir: &std::path::Path) -> ShellRunner {
        Self::start_at(srv, &srv.base, runner_id, token, dir).await
    }

    /// Registered with the server at `url`.
    pub async fn start_at(srv: &TestServer, url: &str, runner_id: i64, token: &str, dir: &std::path::Path) -> ShellRunner {
        let cfg_path = dir.join("config.toml");
        let mut cfg = forgust_runner::register::register(&cfg_path, url, token, None).await.unwrap();
        cfg.docker.slots = 0;
        cfg.shell.slots = 2;
        cfg.shell.agent = Some(tokio::task::spawn_blocking(step_agent).await.unwrap());
        cfg.save(&cfg_path).unwrap();
        let cfg = forgust_runner::config::Config::load(&cfg_path).unwrap();
        let shared = forgust_runner::agent_session::Shared::new(&cfg).unwrap();
        let shell = forgust_runner::shell::ShellExecutor::as_runner_user_for_tests(&cfg, shared).unwrap();
        let (stop, _task) = connect(srv, runner_id, cfg, Arc::new(shell)).await;
        ShellRunner { stop: Some(stop), _task }
    }

    /// Stop it, and wait until it has.
    pub async fn stop(mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        let task = std::mem::replace(&mut self._task, tokio::spawn(async { Ok(()) }));
        tokio::time::timeout(Duration::from_secs(30), task).await.unwrap().unwrap().unwrap();
    }
}

impl Drop for ShellRunner {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
    }
}

type RunnerTask = tokio::task::JoinHandle<anyhow::Result<()>>;

/// Run the runner of `cfg` with `executor` until the sender is used, once connected.
async fn connect(
    srv: &TestServer,
    runner_id: i64,
    cfg: forgust_runner::config::Config,
    executor: Arc<dyn Executor>,
) -> (oneshot::Sender<()>, RunnerTask) {
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(forgust_runner::connection::run_with(cfg, Some(executor), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(10), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;
    (stop, task)
}

/// A real Forgust runner ([`DockerRunner`]) of the instance, made by the admin `admin` with `tags`.
pub async fn docker_instance_runner(srv: &TestServer, admin: &super::Client, tags: &[&str], untagged: bool) -> DockerRunner {
    let r = admin.ok_post("/api/v1/admin/runners", json!({ "description": "real", "tags": tags, "run_untagged": untagged })).await;
    DockerRunner::start(srv, r["id"].as_i64().unwrap(), r["token"].as_str().unwrap()).await
}

/// The pipeline of Forgust's own of `source` (the only one), once it ended:
/// its id and status, its jobs' logs printed.
pub async fn builtin_pipeline_ended(srv: &TestServer, source: &str, wait: Duration) -> (i64, String) {
    let (id, status) = eventually("the pipeline to end", wait, || async {
        let p: Option<(i64, String)> = sqlx::query_as("SELECT id, status FROM ci_pipelines WHERE source = $1")
            .bind(source)
            .fetch_optional(&srv.state.db)
            .await
            .unwrap();
        p.filter(|(_, s)| matches!(s.as_str(), "success" | "failed" | "canceled"))
    })
    .await;
    for b in forgust_db::ci::builds_of_pipeline(&srv.state.db, id).await.unwrap() {
        let log = forgust_server::ci::trace::read(&srv.state, &b, 0, 1 << 20).await.unwrap_or_default();
        eprintln!("--- {} ({})\n{}", b.name, b.status, super::plain_log(&String::from_utf8_lossy(&log)));
    }
    (id, status)
}

/// Wait until the server is done with the ended job `id`, and the work it
/// queued done. A scripted runner's job: until the server said it recorded
/// its end (everything its end sets off, the pipeline moving on included,
/// has run then). Another runner's: until its pipeline moved on (finished,
/// or another of its jobs still to go). What a finished pipeline starts (a
/// built-in feature's `on_pipeline_finished`) may still be going: tests poll
/// for its effects.
pub async fn job_settled(srv: &TestServer, id: i64) {
    let key = (srv.base.trim_end_matches('/').to_owned(), id);
    if GIVEN.lock().unwrap().contains(&key) {
        eventually("the server to record the job's end", Duration::from_secs(20), || async {
            RECORDED.lock().unwrap().contains(&key).then_some(())
        })
        .await;
        super::wait_jobs(&srv.state).await;
        return;
    }
    let ended = forgust_server::ci::pipeline::is_complete;
    eventually("the job to settle", Duration::from_secs(20), || async {
        let b = forgust_db::ci::build(&srv.state.db, id).await.unwrap()?;
        if !ended(&b.status) {
            return None;
        }
        let p = forgust_db::ci::pipeline(&srv.state.db, b.pipeline_id).await.unwrap()?;
        let others = forgust_db::ci::builds_of_pipeline(&srv.state.db, b.pipeline_id).await.unwrap();
        (ended(&p.status) || others.iter().any(|o| o.id != id && !o.retried && !ended(&o.status))).then_some(())
    })
    .await;
    super::wait_jobs(&srv.state).await;
}
