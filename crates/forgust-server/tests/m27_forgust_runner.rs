//! Forgust's own runner against the server: registration spends
//! the runner's token and binds the runner's key; the connection proves the key.
//! The real `forgust-runner` crate plays the runner.

mod common;

use std::time::Duration;

use common::*;
use forgust_db::ci_actions::UseKind;
use forgust_runner::config::Config as RunnerConfig;
use forgust_runner::key::RunnerKey;
use forgust_server::events::Event;
use serde_json::json;

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn register_then_connect(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let dir = tempfile::tempdir().unwrap();

    let cfg_path = dir.path().join("config.toml");
    let cfg = forgust_runner::register::register(&cfg_path, &srv.base, &token, Some("ci-1".into())).await.unwrap();
    assert_eq!(cfg.runner_id, runner_id);

    // the token is spent
    let again = forgust_runner::register::register(&dir.path().join("other.toml"), &srv.base, &token, None).await;
    assert!(again.unwrap_err().to_string().contains("already used runner token"));
    assert!(forgust_db::ci::runner(&srv.state.db, runner_id).await.unwrap().unwrap().registered);
    // gitlab-runner's API is gone
    let (status, _) = Client::new(&srv.base).post("/api/v4/runners/verify", json!({ "token": token })).await;
    assert_eq!(status, 404);

    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run(RunnerConfig::load(&cfg_path).unwrap(), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(5), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    let m = forgust_db::ci::machine(&srv.state.db, runner_id).await.unwrap().expect("its machine");
    assert_eq!(m.version, env!("CARGO_PKG_VERSION"));
    assert_eq!((m.platform.as_str(), m.executor.as_str()), (std::env::consts::OS, "docker"));

    // what the runner pages show: registered, online, its machine and slots
    let project = forgust_db::ci::runner(&srv.state.db, runner_id).await.unwrap().unwrap().project_id.unwrap();
    let listed = |owner: &Client| {
        let owner = owner.clone();
        async move { owner.ok_get(&format!("/api/v1/projects/{project}/runners")).await[0].clone() }
    };
    let r = eventually("the runner to show online", Duration::from_secs(20), || async {
        Some(listed(&owner).await).filter(|r| r["status"] == "online")
    })
    .await;
    assert_eq!((r["registered"].as_bool(), r["running_jobs"].as_i64()), (Some(true), Some(0)), "{r}");
    let m = &r["machine"];
    assert_eq!((m["name"].as_str(), m["connected"].as_bool()), (Some("ci-1"), Some(true)), "{m}");
    // no executor yet (`run` without one): advertised with no free slot
    assert_eq!(
        m["executors"],
        json!([{ "kind": "docker", "slots_total": RunnerConfig::load(&cfg_path).unwrap().docker.slots, "slots_free": 0, "limits": null }])
    );

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
    eventually("the server to see the runner leave", Duration::from_secs(5), || async {
        (!srv.state.forgust_runners.is_connected(runner_id)).then_some(())
    })
    .await;
    // offline at once, not two minutes later
    let r = eventually("the runner to show offline", Duration::from_secs(20), || async {
        Some(listed(&owner).await).filter(|r| r["status"] == "offline")
    })
    .await;
    assert_eq!(r["machine"]["connected"], false);
}

/// A runner whose jobs run on its machine itself: its settings say so, for
/// its command to be given again. It needs a tag, which its jobs ask for it
/// by, and is never the instance's: they could read each other's secrets.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_runner_without_docker_is_one_by_its_settings(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let admin = srv.user("root", true).await;
    let project = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await["id"].as_i64().unwrap();
    let runners = format!("/api/v1/projects/{project}/runners");

    let (status, why) = owner.post(&runners, json!({ "host": true })).await;
    assert!(status == 400 && why.to_string().contains("needs a tag"), "{status} {why}");
    let (status, why) = admin.post("/api/v1/admin/runners", json!({ "host": true, "tags": ["bench"] })).await;
    assert!(status == 400 && why.to_string().contains("a project's or a group's"), "{status} {why}");

    let id = owner.ok_post(&runners, json!({ "host": true, "tags": ["bench"] })).await["id"].as_i64().unwrap();
    let one = format!("/api/v1/runners/{id}");
    let r = owner.ok_get(&one).await;
    // a job without tags has an image
    assert_eq!((r["host"].as_bool(), r["run_untagged"].as_bool()), (Some(true), Some(false)), "{r}");

    // changed by who doesn't know of it (a script, a page of before): still one, still with a tag
    let (status, r) = owner.put(&one, json!({ "tags": ["bench", "gpu"], "run_untagged": true })).await;
    assert_eq!((status, r["host"].as_bool(), r["run_untagged"].as_bool()), (200, Some(true), Some(false)), "{r}");
    assert_eq!(owner.put(&one, json!({ "tags": [] })).await.0, 400);

    // Docker's after all: the same runner, no tag needed
    let (status, r) = owner.put(&one, json!({ "host": false })).await;
    assert_eq!((status, r["host"].as_bool(), r["run_untagged"].as_bool()), (200, Some(false), Some(true)), "{r}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_wrong_key_is_refused_for_good(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let cfg = forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();

    // someone copied the config but not the key
    RunnerKey::generate().unwrap().save(&cfg.key_file).unwrap();
    assert!(cfg.key_file.starts_with(dir.path()));
    let cfg = RunnerConfig::load(&cfg_path).unwrap();
    let err = tokio::time::timeout(Duration::from_secs(10), forgust_runner::connection::run(cfg, std::future::pending()))
        .await
        .expect("a permanent refusal stops the runner")
        .unwrap_err();
    assert!(err.to_string().contains("unknown runner or wrong key"), "{err}");
    assert!(!srv.state.forgust_runners.is_connected(runner_id));
}

/// Forgust at a localhost URL: a runner on the machine uses it as it is, one in
/// a container comes by another name, over TLS, with the same token.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_local_server_has_runners_beside_it_too(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    for (url, pinned) in [(srv.base.clone(), false), (srv.base.replacen("http", "https", 1), true)] {
        let r = owner.ok_post(&format!("/api/v1/projects/{}/runners", p["id"]), json!({ "description": "r" })).await;
        assert_eq!(r["url"], srv.base);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = forgust_runner::register::register(&path, &url, r["token"].as_str().unwrap(), None).await.unwrap();
        assert_eq!(cfg.ca_file.is_some(), pinned);
        let runner = tokio::spawn(forgust_runner::connection::run(cfg, std::future::pending()));
        let id = r["id"].as_i64().unwrap();
        eventually("the runner", Duration::from_secs(10), || async { srv.state.forgust_runners.is_connected(id).then_some(()) }).await;
        runner.abort();
    }
}

/// A runner registered with an Ed25519 key moves to its ML-DSA one by itself;
/// the old key is then worth nothing.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_ed25519_runner_gets_its_new_key(pool: sqlx::PgPool) {
    use forgust_runner_protocol::auth::KeyAlg;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let cfg = forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();

    // as one of 0.15 left it, here and on its machine
    let old = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
    let known = async || forgust_db::ci::forgust_runner_key(&srv.state.db, runner_id).await.unwrap().unwrap();
    let registered = known().await;
    let set = async |k: &[u8]| {
        sqlx::query("UPDATE ci_runners SET public_key = $2 WHERE id = $1").bind(runner_id).bind(k).execute(&srv.state.db).await.unwrap();
    };
    set(old.verifying_key().as_bytes()).await;
    let file = |seed: [u8; 32]| std::fs::write(&cfg.key_file, format!("forgust-runner-key ed25519 {}\n", hex::encode(seed))).unwrap();
    let run = || forgust_runner::connection::run(RunnerConfig::load(&cfg_path).unwrap(), std::future::pending());

    // another Ed25519 key can't bring its own
    file([8; 32]);
    let err = tokio::time::timeout(Duration::from_secs(10), run()).await.expect("refused for good").unwrap_err();
    assert!(err.to_string().contains("wrong key"), "{err}");
    assert_eq!(known().await, old.verifying_key().as_bytes());

    // twice: the file stays the same, and works before and after
    file([9; 32]);
    let new = RunnerKey::load(&cfg.key_file).unwrap().public_key();
    assert_eq!(new.alg, KeyAlg::MlDsa65);
    for _ in 0..2 {
        let runner = tokio::spawn(run());
        eventually("the runner", Duration::from_secs(10), || async { srv.state.forgust_runners.is_connected(runner_id).then_some(()) })
            .await;
        assert_eq!(hex::encode(known().await), new.key);
        runner.abort();
        eventually("its end", Duration::from_secs(10), || async { (!srv.state.forgust_runners.is_connected(runner_id)).then_some(()) })
            .await;
    }
    assert_ne!(known().await, registered);
}

/// A runner of 0.15 (an Ed25519 key, and no other to give) is told to upgrade,
/// as it registers or connects, and its token isn't spent.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_old_runner_is_told_to_upgrade(pool: sqlx::PgPool) {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let old = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
    let public = hex::encode(old.verifying_key().as_bytes());
    let platform = json!({ "os": "linux", "arch": "amd64" });
    let body = json!({ "token": token, "public_key": { "alg": "ed25519", "key": public }, "name": "old", "runner_version": "0.15.0", "platform": platform });
    let r = reqwest::Client::new().post(format!("{}/api/runner/v1/register", srv.base)).json(&body).send().await.unwrap();
    assert_eq!(r.status(), 400);
    assert!(r.text().await.unwrap().contains("too old"));

    let dir = tempfile::tempdir().unwrap();
    forgust_runner::register::register(&dir.path().join("config.toml"), &srv.base, &token, None).await.expect("the token still works");
    sqlx::query("UPDATE ci_runners SET public_key = $2 WHERE id = $1")
        .bind(runner_id)
        .bind(old.verifying_key().as_bytes().as_slice())
        .execute(&srv.state.db)
        .await
        .unwrap();
    let ws = format!("{}/api/runner/v1/connect", srv.base.replacen("http", "ws", 1));
    let (mut ws, _) = tokio_tungstenite::connect_async(ws).await.unwrap();
    let hello = json!({ "type": "hello", "protocol": 1, "runner_id": runner_id, "runner_version": env!("CARGO_PKG_VERSION"), "name": "old", "platform": platform, "executors": [] });
    for m in [hello, json!({ "type": "authenticate", "signature": "00" })] {
        ws.send(Message::text(m.to_string())).await.unwrap();
        let answer: serde_json::Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        if m["type"] == "authenticate" {
            assert_eq!((answer["type"].as_str(), answer["reason"].as_str()), (Some("refused"), Some("unsupported_version")), "{answer}");
            assert!(answer["message"].as_str().unwrap().contains("too old"), "{answer}");
        }
    }
}

/// Plays an executor: logs each `run:` step; `exit N` fails with N,
/// `sleep` waits to be canceled, `pause` to be released (or canceled).
/// Records the jobs it was given, and those canceled.
struct FakeExecutor {
    seen: std::sync::Arc<std::sync::Mutex<Vec<forgust_runner_protocol::job::Job>>>,
    canceled: std::sync::Arc<std::sync::Mutex<Vec<i64>>>,
    /// `pause` waits for this.
    release: std::sync::Arc<tokio::sync::Notify>,
}

impl FakeExecutor {
    fn new() -> Self {
        Self { seen: Default::default(), canceled: Default::default(), release: Default::default() }
    }
}

impl forgust_runner::executor::Executor for FakeExecutor {
    fn kind(&self) -> forgust_runner_protocol::message::ExecutorKind {
        forgust_runner_protocol::message::ExecutorKind::Docker
    }

    fn slots(&self) -> u32 {
        2
    }

    fn run(
        &self,
        job: forgust_runner_protocol::job::Job,
        log: forgust_runner::executor::Log,
        mut cancel: forgust_runner::executor::Cancel,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = forgust_runner::executor::JobResult> + Send>> {
        use forgust_runner::executor::JobResult;
        use forgust_runner_protocol::job::StepKind;
        use forgust_runner_protocol::message::{FailureReason, Phase};
        self.seen.lock().unwrap().push(job.clone());
        let release = self.release.clone();
        let canceled = self.canceled.clone();
        Box::pin(async move {
            for step in &job.steps {
                log.phase(Phase::Step { id: step.id.clone() });
                match &step.kind {
                    StepKind::Checkout(c) => log.line(&format!("checkout {}", c.sha)),
                    StepKind::Run { script, .. } => {
                        // this fake runner has no agent: scripts here are plain
                        let script = script.as_plain().unwrap_or_default();
                        log.line(&format!("$ {script}"));
                        if let Some(code) = script.strip_prefix("exit ") {
                            return JobResult::failed(FailureReason::ScriptFailure, code.trim().parse().ok());
                        }
                        if script == "pause" {
                            tokio::select! {
                                () = release.notified() => log.line("after the pause"),
                                () = cancel.cancelled() => {
                                    canceled.lock().unwrap().push(job.id.0);
                                    return JobResult::canceled();
                                }
                            }
                        }
                        if script.starts_with("sleep") {
                            cancel.cancelled().await;
                            log.line("stopped");
                            return JobResult::canceled();
                        }
                    }
                    // the agent fetches it; as if it called another function by tag
                    StepKind::Action(a) => {
                        log.line(&format!("action {:?}", a.source));
                        // what `./nested` calls, as the runner pins it
                        if matches!(&a.source, forgust_runner_protocol::job::ActionSource::Oci { .. })
                            || matches!(&a.source, forgust_runner_protocol::job::ActionSource::Local { path } if path == "nested")
                        {
                            log.pinned(NESTED, NESTED_DIGEST);
                        }
                    }
                    // the Docker executor's: m29
                    other => log.line(&format!("transfer {:?}", other.transfer())),
                }
            }
            log.phase(Phase::Cleanup);
            JobResult::success()
        })
    }
}

const NESTED: &str = "registry.example.com/f/inner:2";
const NESTED_DIGEST: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";

const WORKFLOW: &str = r#"on: push
defaults: { image: "alpine:3.20" }
jobs:
  build:
    steps: [{ run: echo build }]
  test:
    needs: [build]
    allow-failure: { exit-codes: [3] }
    steps: [{ run: exit 3 }]
  wait:
    needs: [build]
    steps: [{ run: sleep forever }]
"#;

/// What the runner page says of a machine: what its runner sends, each project of its caches
/// named only to who manages the runner and may see the project.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_machine_and_its_caches(pool: sqlx::PgPool) {
    use forgust_runner_protocol::message::{
        CachePart, CacheParts, CacheUsage, DiskUsage, DiskUse, ExecutorKind, HostUsage, JobLimits, MirrorsUsage, ProjectCaches,
    };

    /// An executor that only says what it has.
    struct Machine(CacheUsage, HostUsage);
    impl forgust_runner::executor::Executor for Machine {
        fn kind(&self) -> ExecutorKind {
            ExecutorKind::Docker
        }
        fn slots(&self) -> u32 {
            4
        }
        fn limits(&self) -> JobLimits {
            JobLimits { cpu_millis: Some(1500), memory_bytes: Some(4 << 30) }
        }
        fn cache_usage(&self) -> Option<CacheUsage> {
            Some(self.0.clone())
        }
        fn host_usage(&self) -> Option<HostUsage> {
            Some(self.1.clone())
        }
        fn run(
            &self,
            _: forgust_runner_protocol::job::Job,
            _: forgust_runner::executor::Log,
            _: forgust_runner::executor::Cancel,
        ) -> std::pin::Pin<Box<dyn Future<Output = forgust_runner::executor::JobResult> + Send>> {
            unreachable!("no job is sent to it")
        }
    }

    let srv = TestServer::start_with(pool, |c| c.ci.runner_heartbeat_secs = 1).await;
    let (admin, owner, bob) = (srv.user("root", true).await, srv.user("alice", false).await, srv.user("bob", false).await);
    let mut ids = vec![];
    for (who, name) in [(&owner, "app"), (&bob, "secret")] {
        ids.push(who.ok_post("/api/v1/projects", json!({ "name": name })).await["id"].as_i64().unwrap());
    }
    let (mine, hidden, gone) = (ids[0], ids[1], 987_654);
    let caches = |project_id, bytes| ProjectCaches { project_id, bytes, entries: 1 };
    let machine = || {
        let usage = CacheUsage {
            bytes: 60,
            entries: 4,
            max_bytes: 100,
            parts: Some(CacheParts {
                jobs: CachePart { bytes: 50, entries: 3 },
                actions: CachePart { bytes: 10, entries: 1 },
                ..CacheParts::default()
            }),
            mirrors: Some(MirrorsUsage { bytes: 7, entries: 1, max_bytes: 70 }),
            projects: vec![caches(mine, 30), caches(hidden, 15), caches(gone, 5)],
        };
        let host = HostUsage {
            cpus: 8,
            cpu_percent: Some(12),
            memory_bytes: 16 << 30,
            memory_used_bytes: Some(4 << 30),
            disks: vec![DiskUsage { holds: vec![DiskUse::Jobs, DiskUse::Caches], total_bytes: 1000, free_bytes: 250 }],
        };
        std::sync::Arc::new(Machine(usage, host))
    };

    // an instance runner, and one of alice's project, whose runner says it kept bob's caches too
    let instance = admin.ok_post("/api/v1/admin/runners", json!({ "description": "shared" })).await;
    let own = owner.ok_post(&format!("/api/v1/projects/{mine}/runners"), json!({ "description": "own" })).await;
    let mut dirs = vec![];
    for r in [&instance, &own] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        forgust_runner::register::register(&path, &srv.base, r["token"].as_str().unwrap(), None).await.unwrap();
        tokio::spawn(forgust_runner::connection::run_with(RunnerConfig::load(&path).unwrap(), Some(machine()), std::future::pending()));
        dirs.push(dir);
    }
    let page = async |who: &Client, r: &serde_json::Value| {
        let one = format!("/api/v1/runners/{}", r["id"]);
        eventually("the runner's caches", Duration::from_secs(10), || async {
            Some(who.ok_get(&one).await).filter(|r| !r["machine"]["cache"].is_null())
        })
        .await["machine"]
            .clone()
    };
    let named = |m: &serde_json::Value| -> Vec<(i64, Option<String>)> {
        let of = |p: &serde_json::Value| (p["project_id"].as_i64().unwrap(), p["project_path"].as_str().map(str::to_owned));
        m["cache"]["projects"].as_array().unwrap().iter().map(of).collect()
    };

    let m = page(&admin, &instance).await;
    assert_eq!(m["resources"], serde_json::to_value(&machine().1).unwrap());
    assert_eq!(m["executors"][0]["limits"], json!({ "cpu_millis": 1500, "memory_bytes": 4u64 << 30 }));
    assert_eq!(m["release"], "current");
    assert_eq!(m["cache"]["parts"], serde_json::to_value(machine().0.parts).unwrap());
    assert_eq!(m["cache"]["mirrors"], serde_json::to_value(machine().0.mirrors).unwrap());
    let all = [(mine, Some("alice/app".to_owned())), (hidden, Some("bob/secret".to_owned())), (gone, None)];
    assert_eq!(named(&m), all, "{m}");
    // its runner can't make the server tell alice what bob's project is called
    let m = page(&owner, &own).await;
    assert_eq!(named(&m), [(mine, Some("alice/app".to_owned())), (hidden, None), (gone, None)], "{m}");

    // the instance's in a project's list: its machine, not for which projects it works
    let list = owner.ok_get(&format!("/api/v1/projects/{mine}/runners")).await;
    let shared = list.as_array().unwrap().iter().find(|r| r["id"] == instance["id"]).unwrap();
    assert_eq!(shared["can_manage"], false);
    assert_eq!((shared["machine"]["cache"]["bytes"].as_i64(), named(&shared["machine"])), (Some(60), vec![]), "{shared}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn runs_workflow_jobs(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let project = forgust_db::ci::runner(&srv.state.db, runner_id).await.unwrap().unwrap().project_id.unwrap();
    owner
        .ok_post(
            &format!("/api/v1/projects/{project}/variables"),
            json!({ "key": "DEPLOY_TOKEN", "value": "s3cr3t-value-123", "masked": true }),
        )
        .await;
    // Docker Hub credentials ("bob:hub-pass"), GitLab's way
    owner
        .ok_post(
            &format!("/api/v1/projects/{project}/variables"),
            json!({ "key": "DOCKER_AUTH_CONFIG", "value": r#"{"auths": {"https://index.docker.io/v1/": {"auth": "Ym9iOmh1Yi1wYXNz"}}}"# }),
        )
        .await;
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();

    let executor = std::sync::Arc::new(FakeExecutor::new());
    let seen = executor.seen.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(RunnerConfig::load(&cfg_path).unwrap(), Some(executor), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(5), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    // a push: build runs first, then test and wait side by side
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", WORKFLOW, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let pipeline = eventually("the pipeline", Duration::from_secs(20), || async {
        sqlx::query_scalar::<_, i64>("SELECT id FROM ci_pipelines WHERE project_id = $1")
            .bind(project)
            .fetch_optional(&srv.state.db)
            .await
            .unwrap()
    })
    .await;
    let status_of = |name: &'static str| {
        let db = srv.state.db.clone();
        async move { forgust_db::ci::builds_of_pipeline(&db, pipeline).await.unwrap().into_iter().find(|b| b.name == name).unwrap() }
    };
    eventually("build to succeed and test to fail", Duration::from_secs(20), || async {
        let (b, t) = (status_of("build").await, status_of("test").await);
        (b.status == "success" && t.status == "failed").then_some(())
    })
    .await;
    let wait = eventually("wait to run", Duration::from_secs(20), || async {
        let w = status_of("wait").await;
        (w.status == "running").then_some(w)
    })
    .await;

    // the runner's pages: one job running now, its latest jobs newest first
    let listed = owner.ok_get(&format!("/api/v1/projects/{project}/runners")).await;
    assert_eq!(listed[0]["running_jobs"], 1, "{listed}");
    let jobs = owner.ok_get(&format!("/api/v1/runners/{runner_id}/jobs")).await;
    let names: Vec<&str> = jobs.as_array().unwrap().iter().map(|j| j["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 3, "{jobs}");
    assert_eq!(names[2], "build", "{jobs}");
    assert_eq!(
        (jobs[2]["project_path"].as_str(), jobs[2]["status"].as_str(), jobs[2]["git_ref"].as_str()),
        (Some("alice/app"), Some("success"), Some("main"))
    );
    let older = owner.ok_get(&format!("/api/v1/runners/{runner_id}/jobs?before={}", jobs[1]["id"])).await;
    assert_eq!(older.as_array().unwrap().len(), 1, "{older}");
    // what it runs now, and where that is
    let now = eventually("the running job's step", Duration::from_secs(10), || async {
        let running = owner.ok_get(&format!("/api/v1/runners/{runner_id}/running_jobs")).await;
        assert_eq!(running.as_array().unwrap().len(), 1, "{running}");
        // its checkout is a step too, and may still be going
        Some(running[0].clone()).filter(|j| j["phase"]["kind"] == "step" && j["step_name"] == "Run sleep forever")
    })
    .await;
    assert_eq!((now["id"].as_i64(), now["project_path"].as_str()), (Some(wait.id), Some("alice/app")), "{now}");
    // someone who can't manage the runner doesn't see them
    let bob = srv.user("bob", false).await;
    for list in ["jobs", "running_jobs"] {
        let (status, _) = bob.get(&format!("/api/v1/runners/{runner_id}/{list}")).await;
        assert_eq!(status, 404, "{list}");
    }

    // what the runner received
    {
        let seen = seen.lock().unwrap();
        let build = seen.iter().find(|j| j.name == "build").unwrap();
        let env = |k: &str| build.env.iter().rev().find(|e| e.name == k).cloned();
        assert_eq!(env("CI_JOB_ID").unwrap().value, build.id.0.to_string());
        assert_eq!(env("CI_PROJECT_PATH").unwrap().value, "alice/app");
        assert!(env("CI_JOB_STAGE").is_none(), "a workflow job has no stage");
        let secret = env("DEPLOY_TOKEN").unwrap();
        assert!(secret.masked && secret.value == "s3cr3t-value-123");
        assert!(!build.token.is_empty());
        assert_eq!(build.image.as_ref().unwrap().name, "alpine:3.20");
        let pull = build.image.as_ref().unwrap().credentials.as_ref().expect("Docker Hub credentials from DOCKER_AUTH_CONFIG");
        assert_eq!((pull.username.as_str(), pull.password.as_str()), ("bob", "hub-pass"));
    }

    // the test job's exit code 3 is allowed; its log came through
    let test = status_of("test").await;
    assert!(test.allow_failure, "exit code 3 is allowed");
    assert_eq!(test.exit_code, Some(3));
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", test.id)).await;
    assert!(plain_log(trace["content"].as_str().unwrap()).ends_with("$ exit 3\n"), "{trace}");

    // canceling a running job reaches the runner
    owner.ok_post(&format!("/api/v1/projects/{project}/jobs/{}/cancel", wait.id), json!({})).await;
    eventually("wait to be canceled", Duration::from_secs(20), || async { (status_of("wait").await.status == "canceled").then_some(()) })
        .await;
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", wait.id)).await;
    assert!(plain_log(trace["content"].as_str().unwrap()).ends_with("$ sleep forever\nstopped\n"), "{trace}");
    // the pipeline follows its jobs a moment later
    eventually("the pipeline to end canceled", Duration::from_secs(20), || async {
        let p = forgust_db::ci::pipeline(&srv.state.db, pipeline).await.unwrap().unwrap();
        (p.status == "canceled").then_some(())
    })
    .await;

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_runner_without_executor_gets_no_job(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run(RunnerConfig::load(&cfg_path).unwrap(), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(5), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", "on: push\ndefaults: { image: alpine }\njobs:\n  a: { steps: [{ run: x }] }\n", "ci")
        .await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    // it announced no free slot: the job waits, untouched
    let (status, runner_of): (String, Option<i64>) =
        sqlx::query_as("SELECT status, runner_id FROM ci_builds").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!((status.as_str(), runner_of), ("pending", None));
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

/// Another runner of `project`, registered and never started: one that could
/// take its jobs, so their caches go to the server. Its own folder, since
/// registering writes the key next to the config.
async fn standby_runner(srv: &TestServer, owner: &Client, project: i64) -> i64 {
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": "standby" })).await;
    let dir = tempfile::tempdir().unwrap();
    forgust_runner::register::register(&dir.path().join("config.toml"), &srv.base, r["token"].as_str().unwrap(), None).await.unwrap();
    r["id"].as_i64().unwrap()
}

/// A registered runner with the fake executor, and a project with a workflow
/// whose one job pauses: (runner id, project id, executor, stop, the runner task).
async fn paused_job(
    srv: &TestServer,
    owner: &Client,
) -> (
    i64,
    i64,
    std::sync::Arc<FakeExecutor>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
    tempfile::TempDir,
) {
    let (_, runner_id, token) = project_runner(owner, "forgust").await;
    let project = forgust_db::ci::runner(&srv.state.db, runner_id).await.unwrap().unwrap().project_id.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    let executor = std::sync::Arc::new(FakeExecutor::new());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let dyn_exec: std::sync::Arc<dyn forgust_runner::executor::Executor> = executor.clone();
    let runner = tokio::spawn(forgust_runner::connection::run_with(RunnerConfig::load(&cfg_path).unwrap(), Some(dyn_exec), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(5), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(
        &work,
        ".forgust/workflows/ci.yml",
        "on: push\ndefaults: { image: alpine }\njobs:\n  long: { steps: [{ run: pause }] }\n",
        "ci",
    )
    .await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    eventually("the job to run", Duration::from_secs(20), || async {
        let b: Option<(String, i64)> =
            sqlx::query_as("SELECT status, trace_size FROM ci_builds").fetch_optional(&srv.state.db).await.unwrap();
        b.filter(|(s, size)| s == "running" && *size > 0).map(|_| ())
    })
    .await;
    (runner_id, project, executor, stop, runner, dir)
}

async fn the_build(srv: &TestServer) -> forgust_db::ci::Build {
    let id: i64 = sqlx::query_scalar("SELECT id FROM ci_builds").fetch_one(&srv.state.db).await.unwrap();
    forgust_db::ci::build(&srv.state.db, id).await.unwrap().unwrap()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_job_survives_a_lost_connection(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (runner_id, project, executor, stop, runner, _dir) = paused_job(&srv, &owner).await;
    let mut events = srv.state.events.subscribe();

    // the connection drops; the job goes on and ends while it's down
    srv.state.forgust_runners.disconnect(runner_id);
    executor.release.notify_one();
    // back within the grace period: resumed, its log completed, reported
    eventually("the job to succeed", Duration::from_secs(20), || async { (the_build(&srv).await.status == "success").then_some(()) }).await;
    let b = the_build(&srv).await;
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", b.id)).await;
    let log = &plain_log(trace["content"].as_str().unwrap());
    assert!(log.ends_with("$ pause\nafter the pause\n"), "{log}");
    assert_eq!(log.matches("$ pause").count(), 1, "nothing sent twice: {log}");
    // its phases too, the one that started while the connection was down included
    let job = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}", b.id)).await;
    let phases: Vec<(&str, Option<&str>, bool)> = job["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["kind"].as_str().unwrap(), p["step"].as_str(), p["duration"].is_number()))
        .collect();
    assert_eq!(phases, [("step", Some("checkout"), true), ("step", Some("step-1"), true), ("cleanup", None, true)], "{job}");
    // and the job's page heard of them: it reads the job's times again
    assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|e| e == Event::JobPhase { project_id: project, job_id: b.id }));

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

/// A job whose log the database refuses `refusals` times, midway and at its
/// end: the log is whole all the same, each line once.
async fn a_log_survives_refused_writes(pool: sqlx::PgPool, refusals: u32, reconnects: bool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let project = forgust_db::ci::runner(&srv.state.db, runner_id).await.unwrap().unwrap().project_id.unwrap();
    let mut runner = common::scripted_runner::ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", "on: push\ndefaults: { image: alpine }\njobs:\n  a: { steps: [{ run: x }] }\n", "ci")
        .await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let job = runner.next().await;
    let id = job.job.id.0;

    // a sequence counts them: a refused write takes nothing back from it
    let refuse = format!(
        "CREATE SEQUENCE refused;
         CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             IF nextval('refused') <= {refusals} THEN RAISE EXCEPTION 'refused by the test'; END IF;
             RETURN NEW;
         END $$;
         CREATE TRIGGER refuse BEFORE INSERT ON ci_job_trace_chunks FOR EACH ROW EXECUTE FUNCTION refuse()"
    );
    let stored = |line: &'static str| {
        let (owner, url) = (owner.clone(), format!("/api/v1/projects/{project}/jobs/{id}/trace"));
        async move {
            eventually("the line to be stored", Duration::from_secs(30), || async {
                let log = plain_log(owner.ok_get(&url).await["content"].as_str().unwrap());
                log.contains(line).then_some(log)
            })
            .await
        }
    };
    job.line("one");
    stored("one").await;
    let connected = || async { forgust_db::ci::machine(&srv.state.db, runner_id).await.unwrap().unwrap().connected_at };
    let first = connected().await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(refuse)).execute(&srv.state.db).await.unwrap();
    job.line("two");
    // a frame of its own, after the refused one
    tokio::time::sleep(Duration::from_millis(500)).await;
    job.line("three");
    stored("three").await;
    assert_eq!(connected().await != first, reconnects, "whether the runner had to come back");

    // the last piece: nothing comes after it but the job's end
    sqlx::query("SELECT setval('refused', 1, false)").execute(&srv.state.db).await.unwrap();
    job.line("four");
    job.finish(common::scripted_runner::Outcome::Success);
    eventually("the job to end", Duration::from_secs(30), || async { (the_build(&srv).await.status == "success").then_some(()) }).await;
    let log = stored("one").await;
    assert!(log.ends_with("one\ntwo\nthree\nfour\n"), "{log}");
    assert_eq!(log.matches("two").count(), 1, "nothing sent twice: {log}");
    runner.stop().await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_log_write_refused_for_a_moment_is_tried_again(pool: sqlx::PgPool) {
    a_log_survives_refused_writes(pool, 2, false).await;
}

/// Longer than the server tries: the runner comes back, and sends again what isn't stored.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_log_write_refused_for_long_is_sent_again(pool: sqlx::PgPool) {
    a_log_survives_refused_writes(pool, 6, true).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_runner_that_never_comes_back_fails_its_jobs(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.ci.runner_grace_secs = 1).await;
    let owner = srv.user("alice", false).await;
    let (_runner_id, _project, _executor, stop, runner, _dir) = paused_job(&srv, &owner).await;
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
    eventually("the job to fail", Duration::from_secs(20), || async {
        let b = the_build(&srv).await;
        (b.status == "failed").then_some(b)
    })
    .await;
    assert_eq!(the_build(&srv).await.failure_reason.as_deref(), Some("runner_system_failure"));
}

/// A TCP proxy to `target` whose server-to-runner direction can be held:
/// what the server sends then waits in the proxy.
async fn holding_proxy(listener: tokio::net::TcpListener, target: String, hold: tokio::sync::watch::Receiver<bool>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    loop {
        let Ok((client, _)) = listener.accept().await else { return };
        let Ok(server) = tokio::net::TcpStream::connect(&target).await else { return };
        let (mut cr, mut cw) = client.into_split();
        let (mut sr, mut sw) = server.into_split();
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut cr, &mut sw).await;
            let _ = sw.shutdown().await;
        });
        let mut hold = hold.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = match sr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if hold.wait_for(|held| !*held).await.is_err() || cw.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
            let _ = cw.shutdown().await;
        });
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_late_accept_is_canceled(pool: sqlx::PgPool) {
    // the runner reaches the server through a proxy that can hold its messages
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", listener.local_addr().unwrap());
    let srv = TestServer::start_with(pool, |c| c.ci.runner_urls = vec![proxy_url.clone()]).await;
    let (hold, held) = tokio::sync::watch::channel(false);
    tokio::spawn(holding_proxy(listener, srv.base.trim_start_matches("http://").to_owned(), held));

    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let project = forgust_db::ci::runner(&srv.state.db, runner_id).await.unwrap().unwrap().project_id.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    let mut cfg = RunnerConfig::load(&cfg_path).unwrap();
    cfg.url = proxy_url.clone();
    let executor = std::sync::Arc::new(FakeExecutor::new());
    let dyn_exec: std::sync::Arc<dyn forgust_runner::executor::Executor> = executor.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(cfg, Some(dyn_exec), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(5), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    // the assignment is held past the time to accept it
    let mut events = srv.state.events.subscribe();
    hold.send(true).unwrap();
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(
        &work,
        ".forgust/workflows/ci.yml",
        "on: push\ndefaults: { image: alpine }\njobs:\n  long: { steps: [{ run: pause }] }\n",
        "ci",
    )
    .await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    eventually("the job to be assigned", Duration::from_secs(20), || async {
        sqlx::query_scalar::<_, i64>("SELECT id FROM ci_builds WHERE status = 'running'").fetch_optional(&srv.state.db).await.unwrap()
    })
    .await;
    let id = eventually("the job back in the queue", Duration::from_secs(20), || async {
        sqlx::query_scalar::<_, i64>("SELECT id FROM ci_builds WHERE status = 'pending' AND runner_id IS NULL")
            .fetch_optional(&srv.state.db)
            .await
            .unwrap()
    })
    .await;
    // its open pages hear it: they take back its start, and the time they count since
    let mut heard = vec![];
    eventually("the pages to hear that it waits again", Duration::from_secs(5), || {
        heard.extend(std::iter::from_fn(|| events.try_recv().ok()).filter_map(|e| match e {
            Event::Job { job_id, status, .. } if job_id == id => Some(status),
            _ => None,
        }));
        std::future::ready(heard.iter().take(3).eq(["pending", "running", "pending"]).then_some(()))
    })
    .await;

    // now the runner gets the assignment, accepts it, and is told to drop it
    hold.send(false).unwrap();
    eventually("the late copy to be canceled", Duration::from_secs(10), || async {
        executor.canceled.lock().unwrap().contains(&id).then_some(())
    })
    .await;
    // then the job, still queued, comes again: one copy runs, to its end
    eventually("the job sent again", Duration::from_secs(20), || async {
        (executor.seen.lock().unwrap().iter().filter(|j| j.id.0 == id).count() == 2).then_some(())
    })
    .await;
    executor.release.notify_one();
    eventually("the job to succeed", Duration::from_secs(20), || async { (the_build(&srv).await.status == "success").then_some(()) }).await;
    assert_eq!(*executor.canceled.lock().unwrap(), vec![id]);
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{id}/trace")).await;
    let log = plain_log(trace["content"].as_str().unwrap());
    assert_eq!(log.matches("$ pause").count(), 1, "only the second copy's log: {log}");

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

/// What a running job may send and fetch beside its connection.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_job_transfers_only_what_it_may(pool: sqlx::PgPool) {
    use forgust_runner_protocol::transfer::{JOB_TOKEN_HEADER, UploadTicket, scoped_cache_key};
    use sha2::Digest;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, project, executor, stop, runner, _dir) = paused_job(&srv, &owner).await;
    // a second runner could take the project's jobs: its caches are kept here
    standby_runner(&srv, &owner, project).await;
    let job = executor.seen.lock().unwrap()[0].clone();
    let protected: bool = sqlx::query_scalar("SELECT protected FROM ci_pipelines").fetch_one(&srv.state.db).await.unwrap();
    let http = reqwest::Client::new();
    let url = |rest: &str| format!("{}/api/runner/v1/jobs/{}/{rest}", srv.base.trim_end_matches('/'), job.id);
    let start = |body: serde_json::Value| http.post(url("uploads")).header(JOB_TOKEN_HEADER, &job.token).json(&body).send();
    let put = |t: &UploadTicket, data: &'static [u8]| {
        assert!(!t.presigned, "the tests' store is local");
        http.put(format!("{}{}", srv.base.trim_end_matches('/'), t.url)).header(JOB_TOKEN_HEADER, &job.token).body(data).send()
    };
    let done = |t: &UploadTicket| http.post(url(&format!("uploads/{}/done", t.id))).header(JOB_TOKEN_HEADER, &job.token).send();

    // without its token: nothing
    let r = http.post(url("uploads")).json(&json!({"kind": "cache", "key": "k", "size": 1, "sha256": "00"})).send().await.unwrap();
    assert!(r.status().is_client_error(), "{}", r.status());

    // the other protection's caches are out of reach, both ways
    let other = scoped_cache_key("deps", !protected);
    let r = start(json!({"kind": "cache", "key": other, "size": 4, "sha256": "00"})).await.unwrap();
    assert_eq!(r.status(), 403);
    let r = http.get(url(&format!("caches/{other}"))).header(JOB_TOKEN_HEADER, &job.token).send().await.unwrap();
    assert_eq!(r.status(), 403);

    // a cache: kept once all its bytes came, then served with its hash
    let key = scoped_cache_key("deps", protected);
    let data: &[u8] = b"zstd";
    let sha = hex::encode(sha2::Sha256::digest(data));
    let r = http.get(url(&format!("caches/{key}"))).header(JOB_TOKEN_HEADER, &job.token).send().await.unwrap();
    assert_eq!(r.status(), 204, "none yet");
    let short: UploadTicket = start(json!({"kind": "cache", "key": key, "size": 5, "sha256": sha})).await.unwrap().json().await.unwrap();
    assert_eq!(put(&short, data).await.unwrap().status(), 400, "fewer bytes than announced");
    let t: UploadTicket = start(json!({"kind": "cache", "key": key, "size": 4, "sha256": sha})).await.unwrap().json().await.unwrap();
    assert_eq!(put(&t, data).await.unwrap().status(), 204);
    assert_eq!(done(&t).await.unwrap().status(), 201);
    let r = http.get(url(&format!("caches/{key}"))).header(JOB_TOKEN_HEADER, &job.token).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["X-Cache-Sha256"].to_str().unwrap(), sha);
    assert_eq!(&r.bytes().await.unwrap()[..], data);
    // the same again: nothing to send
    let r = start(json!({"kind": "cache", "key": key, "size": 4, "sha256": sha})).await.unwrap();
    assert_eq!(r.status(), 204);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM ci_caches").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(kept, 1);
    // saved again with other bytes: the old blob is queued for deletion
    let old: String = sqlx::query_scalar("SELECT blob_key FROM ci_caches").fetch_one(&srv.state.db).await.unwrap();
    let other: &[u8] = b"zst2";
    let t: UploadTicket = start(json!({"kind": "cache", "key": key, "size": 4, "sha256": hex::encode(sha2::Sha256::digest(other))}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(put(&t, other).await.unwrap().status(), 204);
    assert_eq!(done(&t).await.unwrap().status(), 201);
    let queued: i64 =
        sqlx::query_scalar("SELECT count(*) FROM blob_deletions WHERE blob_key = $1").bind(&old).fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(queued, 1);

    // 0 days: an unused cache is never dropped. Rolled back: the server's own
    // sweep, every minute, would drop it if it saw it that old
    let mut tx = srv.state.db.begin().await.unwrap();
    sqlx::query("UPDATE ci_caches SET used_at = now() - interval '20 days'").execute(&mut *tx).await.unwrap();
    assert_eq!(forgust_db::ci_caches::drop_unused(&mut *tx, 0).await.unwrap(), 0);
    tx.rollback().await.unwrap();

    // a restore's fallbacks: the newest cache starting with the first
    // prefix that has one, of the job's own scope only; its key named
    for (k, data) in [("deps-a", &b"aaaa"[..]), ("deps-b", &b"bbbb"[..])] {
        let sha = hex::encode(sha2::Sha256::digest(data));
        let t: UploadTicket = start(json!({"kind": "cache", "key": scoped_cache_key(k, protected), "size": 4, "sha256": sha}))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let body = if k == "deps-a" { &b"aaaa"[..] } else { &b"bbbb"[..] };
        assert_eq!(put(&t, body).await.unwrap().status(), 204);
        assert_eq!(done(&t).await.unwrap().status(), 201);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // newer still, but the other protection's: never given
    sqlx::query("INSERT INTO ci_caches (project_id, key, blob_key, size, sha256) VALUES ($1, $2, 'elsewhere', 4, '00')")
        .bind(the_build(&srv).await.project_id)
        .bind(scoped_cache_key("deps-z", !protected))
        .execute(&srv.state.db)
        .await
        .unwrap();
    let restore = |key: String, fallbacks: &[&str]| {
        let q: Vec<(&str, &str)> = fallbacks.iter().map(|f| ("fallback", *f)).collect();
        http.get(url(&format!("caches/{key}"))).query(&q).header(JOB_TOKEN_HEADER, &job.token).send()
    };
    let lint = scoped_cache_key("lint", protected);
    let r = restore(lint.clone(), &["nothing-", "deps-", "d"]).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["X-Cache-Key"].to_str().unwrap(), scoped_cache_key("deps-b", protected));
    assert_eq!(&r.bytes().await.unwrap()[..], b"bbbb");
    // the key itself first
    let r = restore(key.clone(), &["deps-"]).await.unwrap();
    assert_eq!(r.headers()["X-Cache-Key"].to_str().unwrap(), key);
    // a prefix never reaches into the scope's ending
    let r = restore(lint.clone(), &["deps-b-"]).await.unwrap();
    assert_eq!(r.status(), 204);
    let r = restore(lint.clone(), &["deps/"]).await.unwrap();
    assert_eq!(r.status(), 400);
    let many: Vec<&str> = std::iter::repeat_n("d", forgust_runner_protocol::transfer::MAX_FALLBACK_KEYS + 1).collect();
    assert_eq!(restore(lint, &many).await.unwrap().status(), 400);

    // artifacts: zips and gzipped reports only; a job's own needs only
    let r = start(json!({"kind": "artifact", "file_type": "archive", "file_format": "tar", "filename": "a.tar", "size": 1})).await.unwrap();
    assert_eq!(r.status(), 400);
    // every report a workflow can declare
    for (_, kind, _) in forgust_runner_protocol::job::WORKFLOW_REPORTS {
        let r = start(json!({"kind": "artifact", "file_type": kind, "file_format": "gzip", "filename": "r.gz", "size": 1})).await.unwrap();
        assert!(r.status().is_success(), "{kind}: {}", r.status());
    }
    let r = http.get(url(&format!("artifacts/{}", job.id))).header(JOB_TOKEN_HEADER, &job.token).send().await.unwrap();
    assert_eq!(r.status(), 403, "it doesn't need itself");
    // an artifact upload asked for while the job runs, sent after it ended
    let r = start(json!({"kind": "artifact", "file_type": "archive", "file_format": "zip", "filename": "a.zip", "size": 4})).await.unwrap();
    let artifact: UploadTicket = r.json().await.unwrap();

    executor.release.notify_one();
    eventually("the job to succeed", Duration::from_secs(20), || async { (the_build(&srv).await.status == "success").then_some(()) }).await;
    // a job that ended may still send the cache it saved, for a while: its
    // runner sends it after the result
    let late = b"late";
    let late_sha = hex::encode(sha2::Sha256::digest(late));
    let r = start(json!({"kind": "cache", "key": key, "size": 4, "sha256": late_sha})).await.unwrap();
    assert_eq!(r.status(), 201, "a cache within the grace");
    let t: UploadTicket = r.json().await.unwrap();
    assert_eq!(put(&t, late).await.unwrap().status(), 204);
    assert_eq!(done(&t).await.unwrap().status(), 201);
    // but nothing else
    let r = start(json!({"kind": "artifact", "file_type": "archive", "file_format": "zip", "filename": "a.zip", "size": 4})).await.unwrap();
    assert_eq!(r.status(), 403, "no artifact once it ended");
    assert_eq!(put(&artifact, b"zip!").await.unwrap().status(), 403, "nor the bytes of one asked for before");
    assert_eq!(done(&artifact).await.unwrap().status(), 403);
    let r = http.get(url(&format!("caches/{key}"))).header(JOB_TOKEN_HEADER, &job.token).send().await.unwrap();
    assert_eq!(r.status(), 403, "nor a download");
    let cache = json!({"kind": "cache", "key": key, "size": 4, "sha256": "11"});
    // a token that ended before the job (as a requeue ends it) doesn't count
    sqlx::query("UPDATE ci_job_tokens SET expires_at = (SELECT finished_at FROM ci_builds) - interval '1 second'")
        .execute(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(start(cache.clone()).await.unwrap().status(), 403, "a requeued run's token");
    sqlx::query("UPDATE ci_job_tokens SET expires_at = (SELECT finished_at FROM ci_builds)").execute(&srv.state.db).await.unwrap();
    // nor after the grace
    sqlx::query("UPDATE ci_builds SET finished_at = now() - interval '31 minutes'").execute(&srv.state.db).await.unwrap();
    sqlx::query("UPDATE ci_job_tokens SET expires_at = (SELECT finished_at FROM ci_builds)").execute(&srv.state.db).await.unwrap();
    assert_eq!(start(cache).await.unwrap().status(), 403, "past the grace");
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn functions_are_pinned_with_their_pipeline(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let host = srv.base.trim_start_matches("http://").to_owned();
    let greet = format!("{host}/alice/app/greet:1");
    let func = "spec:\n  inputs:\n    who: { type: string }\n---\nexec:\n  command: [echo, \"${{ inputs.who }}\"]\n";
    let v1 = push_image(&srv.base, "alice", "alice/app/greet", "1", &[tar_layer(&[("func.yml", func, 0o644)])]).await;
    // someone else's private image
    let bob = srv.user("bob", false).await;
    bob.ok_post("/api/v1/projects", json!({ "name": "secret", "path": "secret", "visibility": "private" })).await;
    push_image(&srv.base, "bob", "bob/secret/f", "1", &[tar_layer(&[("func.yml", func, 0o644)])]).await;

    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    let executor = std::sync::Arc::new(FakeExecutor::new());
    let seen = executor.seen.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(RunnerConfig::load(&cfg_path).unwrap(), Some(executor), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(5), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = format!(
        "on: push\ndefaults: {{ image: alpine }}\njobs:\n  greet:\n    steps:\n      - uses: {greet}\n        with: {{ who: world }}\n      - uses: ./local\n  local-only:\n    steps: [{{ uses: ./nested }}]\n"
    );
    commit_file(&work, ".forgust/workflows/ci.yml", &ci, "ci").await;
    commit_file(
        &work,
        ".forgust/workflows/missing.yml",
        &format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  m:\n    steps: [{{ uses: \"{host}/alice/app/missing:1\" }}]\n"),
        "missing",
    )
    .await;
    commit_file(
        &work,
        ".forgust/workflows/private.yml",
        &format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  p:\n    steps: [{{ uses: \"{host}/bob/secret/f:1\" }}]\n"),
        "private",
    )
    .await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;

    // an image that isn't there and one the user can't pull read the same: nothing leaks
    let rows: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT workflow_file, status, yaml_errors FROM ci_pipelines WHERE project_id = $1 ORDER BY workflow_file")
            .bind(project)
            .fetch_all(&srv.state.db)
            .await
            .unwrap();
    let failed: Vec<_> = rows.iter().filter(|r| r.1 == "failed").collect();
    assert_eq!(failed.len(), 2, "{rows:?}");
    for (file, _, err) in failed {
        let err = err.as_deref().unwrap();
        assert!(err.starts_with(&format!("{file}: `uses: {host}/")), "{err}");
        assert!(err.ends_with("no such image in this instance's registry, or the pipeline's user can't pull it"), "{err}");
    }

    let build = eventually("greet to succeed", Duration::from_secs(20), || async {
        let b = sqlx::query_as::<_, (i64, String)>("SELECT id, status FROM ci_builds WHERE project_id = $1 AND name = 'greet'")
            .bind(project)
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
        (b.1 == "success").then_some(b.0)
    })
    .await;
    {
        use forgust_runner_protocol::job::{Action, ActionSource, StepKind};
        let seen = seen.lock().unwrap();
        let job = seen.iter().find(|j| j.name == "greet").unwrap();
        let sources: Vec<&ActionSource> = job
            .steps
            .iter()
            .filter_map(|s| match &s.kind {
                StepKind::Action(Action { source, .. }) => Some(source),
                _ => None,
            })
            .collect();
        assert_eq!(
            sources,
            [
                &ActionSource::Oci { reference: greet.clone(), digest: v1.clone(), file: None },
                &ActionSource::Local { path: "local".into() }
            ]
        );
        // our registry with the job token, for nested functions too
        let ours = job.registry_credentials.iter().find(|c| c.registry == host).expect("our registry");
        assert_eq!((ours.username.as_str(), ours.password.as_str()), ("gitlab-ci-token", job.token.as_str()));
    }
    let pins = |id: i64| {
        let owner = &owner;
        async move { owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{id}")).await["actions"].clone() }
    };
    let nested = eventually("the runner's pin", Duration::from_secs(10), || async {
        let a = pins(build).await;
        (a.as_array().unwrap().len() == 2).then_some(a)
    })
    .await;
    assert_eq!(
        nested,
        json!([
            { "reference": greet, "digest": v1, "kind": "function", "url": null, "nested": false },
            { "reference": NESTED, "digest": NESTED_DIGEST, "kind": "function", "url": null, "nested": true },
        ])
    );

    // a job of local functions lists what they called from registries
    let local_only = eventually("local-only to succeed", Duration::from_secs(20), || async {
        let b = sqlx::query_as::<_, (i64, String)>("SELECT id, status FROM ci_builds WHERE project_id = $1 AND name = 'local-only'")
            .bind(project)
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
        (b.1 == "success").then_some(b.0)
    })
    .await;
    let nested_only = eventually("its runner's pin", Duration::from_secs(10), || async {
        let a = pins(local_only).await;
        (!a.as_array().unwrap().is_empty()).then_some(a)
    })
    .await;
    assert_eq!(nested_only, json!([{ "reference": NESTED, "digest": NESTED_DIGEST, "kind": "function", "url": null, "nested": true }]));

    // the tag moves on; a retry still runs what the pipeline pinned
    let v2 = push_image(&srv.base, "alice", "alice/app/greet", "1", &[tar_layer(&[("func.yml", func, 0o644), ("x", "", 0o644)])]).await;
    assert_ne!(v1, v2);
    let retried = owner.ok_post(&format!("/api/v1/projects/{project}/jobs/{build}/retry"), json!({})).await;
    let retried = retried["id"].as_i64().unwrap();
    eventually("the retry to run", Duration::from_secs(20), || async {
        let seen = seen.lock().unwrap();
        seen.iter().any(|j| j.id.0 == retried).then_some(())
    })
    .await;
    {
        let seen = seen.lock().unwrap();
        let job = seen.iter().find(|j| j.id.0 == retried).unwrap();
        assert!(format!("{:?}", job.steps).contains(&v1), "{:?}", job.steps);
    }

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn functions_come_only_from_allowed_sources(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.ci.action_sources = vec!["registry.example.com/functions/".into()]).await;
    let owner = srv.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    let project = p["id"].as_i64().unwrap();
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  x:\n    steps: [{ uses: \"ghcr.io/someone/f:1\" }, { uses: ./ours }]\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    let err: Option<String> = sqlx::query_scalar("SELECT yaml_errors FROM ci_pipelines WHERE project_id = $1")
        .bind(project)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(
        err.as_deref(),
        Some(
            ".forgust/workflows/ci.yml: `uses: ghcr.io/someone/f:1`: functions may only come from `registry.example.com/functions/` on this instance"
        )
    );

    // a job naming more functions than a runner pulls fails up front
    let max = forgust_runner_protocol::job::MAX_FUNCTIONS;
    let steps: Vec<String> = (0..=max).map(|i| format!("{{ uses: \"registry.example.com/functions/f{i}:1\" }}")).collect();
    let ci = format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  many:\n    steps: [{}]\n", steps.join(", "));
    commit_file(&work, ".forgust/workflows/ci.yml", &ci, "many").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    let err: Option<String> = sqlx::query_scalar("SELECT yaml_errors FROM ci_pipelines WHERE project_id = $1 ORDER BY id DESC LIMIT 1")
        .bind(project)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    let want = format!(
        ".forgust/workflows/ci.yml: job `many` uses {} functions from registries and actions from repositories: at most {max}",
        max + 1
    );
    assert_eq!(err.as_deref(), Some(want.as_str()));
}

/// A Docker action's image is checked under its whole name, so a rule for
/// Docker Hub covers its short names.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn docker_images_come_only_from_allowed_sources(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.ci.action_sources = vec!["docker.io/library/".into()]).await;
    let owner = srv.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    let project = p["id"].as_i64().unwrap();
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    // pinned already: no registry is asked
    let (ours, theirs) = (format!("alpine@sha256:{}", "a".repeat(64)), format!("ghcr.io/someone/i@sha256:{}", "b".repeat(64)));
    let ci = format!(
        "on: push\ndefaults: {{ image: alpine }}\njobs:\n  x:\n    steps: [{{ uses: \"docker://{ours}\" }}, {{ uses: \"docker://{theirs}\" }}]\n"
    );
    commit_file(&work, ".forgust/workflows/ci.yml", &ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    let err: Option<String> = sqlx::query_scalar("SELECT yaml_errors FROM ci_pipelines WHERE project_id = $1")
        .bind(project)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    let want = format!(
        ".forgust/workflows/ci.yml: `uses: docker://{theirs}`: Docker actions' images may only come from `docker.io/library/` on this instance"
    );
    assert_eq!(err.as_deref(), Some(want.as_str()));

    let ci = format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  x:\n    steps: [{{ uses: \"docker://{ours}\" }}]\n");
    commit_file(&work, ".forgust/workflows/ci.yml", &ci, "ours only").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    let err: Option<String> = sqlx::query_scalar("SELECT yaml_errors FROM ci_pipelines WHERE project_id = $1 ORDER BY id DESC LIMIT 1")
        .bind(project)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(err, None);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn functions_are_never_pinned_from_internal_addresses(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    let project = p["id"].as_i64().unwrap();
    // an internal service, by address and by name: never contacted
    let inside = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = inside.local_addr().unwrap().port();
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (file, host) in [("ip", format!("127.0.0.1:{port}")), ("name", format!("localhost:{port}"))] {
        let ci = format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  x:\n    steps: [{{ uses: \"{host}/x/f:1\" }}]\n");
        commit_file(&work, &format!(".forgust/workflows/{file}.yml"), &ci, file).await;
    }
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    let errs: Vec<(Option<String>,)> = sqlx::query_as("SELECT yaml_errors FROM ci_pipelines WHERE project_id = $1 ORDER BY workflow_file")
        .bind(project)
        .fetch_all(&srv.state.db)
        .await
        .unwrap();
    let errs: Vec<String> = errs.into_iter().map(|e| e.0.unwrap()).collect();
    assert_eq!(
        errs,
        [
            format!(".forgust/workflows/ip.yml: `uses: 127.0.0.1:{port}/x/f:1` can't be pinned: its registry is on an internal address"),
            format!(".forgust/workflows/name.yml: `uses: localhost:{port}/x/f:1` can't be pinned: its registry is on an internal address"),
        ]
    );
    let contacted = tokio::time::timeout(Duration::from_millis(200), inside.accept()).await;
    assert!(contacted.is_err(), "the internal service was contacted");
}

/// GitHub-style actions from this instance's repositories (`ci.actions_default
/// = "self:<group>"`): pinned to a commit with the pipeline, served to the
/// job's runner, and the actions those call pinned as the job runs.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn actions_are_pinned_to_a_commit_and_served(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.ci.actions_default = "self:alice".into();
    })
    .await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let project = forgust_db::ci::runner(&srv.state.db, runner_id).await.unwrap().unwrap().project_id.unwrap();

    // the action: a repository of alice's, `actions/hello` from `self:alice`
    owner.ok_post("/api/v1/projects", json!({ "name": "actions-hello" })).await;
    let action = srv.work_dir("action");
    must(git(&action, &["init", "-q", "-b", "main"]).await);
    commit_file(&action, "action.yml", "name: hello\nruns:\n  using: composite\n  steps: [{ run: echo hi, shell: sh }]\n", "v1").await;
    must(git(&action, &["tag", "v1"]).await);
    must(git(&action, &["push", "-q", &srv.http_url("alice", "alice/actions-hello"), "main", "v1"]).await);
    let v1 = git(&action, &["rev-parse", "HEAD"]).await.stdout.trim().to_owned();

    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    let executor = std::sync::Arc::new(FakeExecutor::new());
    let seen = executor.seen.clone();
    let release = executor.release.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let dyn_exec: std::sync::Arc<dyn forgust_runner::executor::Executor> = executor.clone();
    let runner = tokio::spawn(forgust_runner::connection::run_with(RunnerConfig::load(&cfg_path).unwrap(), Some(dyn_exec), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(5), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = "on: push\njobs:\n  greet:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/hello@v1\n      - run: pause\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let job = eventually("the job to run", Duration::from_secs(20), || async {
        let seen = seen.lock().unwrap();
        seen.iter().find(|j| j.name == "greet").cloned()
    })
    .await;

    // pinned in the spec, with the commit of the tag
    let source = job.steps.iter().find_map(|s| s.kind.pin().map(|(r, sha, _)| (r.to_owned(), sha.to_owned())));
    assert_eq!(source, Some(("actions/hello@v1".to_owned(), v1.clone())));
    // `runs-on: ubuntu-latest` gave the job its image
    assert_eq!(job.image.as_ref().unwrap().name, "buildpack-deps:noble");
    // GitHub's variables, with Forgust's values
    let env = |k: &str| job.env.iter().rev().find(|e| e.name == k).map(|e| (e.value.clone(), e.file));
    assert_eq!(env("GITHUB_ACTIONS"), Some(("true".into(), false)));
    assert_eq!(env("GITHUB_REPOSITORY"), Some(("alice/app".into(), false)));
    assert_eq!(env("GITHUB_REF"), Some(("refs/heads/main".into(), false)));
    assert_eq!(env("GITHUB_EVENT_NAME"), Some(("push".into(), false)));
    assert_eq!(env("GITHUB_JOB"), Some(("greet".into(), false)));
    assert_eq!(env("GITHUB_SERVER_URL"), Some((srv.base.clone(), false)));
    // both of GitHub's APIs are this server, which says it has neither: never github.com
    for (var, path) in [("GITHUB_API_URL", "/repos/alice/app/issues"), ("GITHUB_API_URL", "/search/issues"), ("GITHUB_GRAPHQL_URL", "")] {
        let api = env(var).unwrap().0;
        assert!(api.starts_with(&srv.base), "{var}: {api}");
        let answer = reqwest::Client::new().post(format!("{api}{path}")).json(&json!({})).send().await.unwrap();
        assert_eq!(answer.status(), 501);
        let said: serde_json::Value = answer.json().await.unwrap();
        assert!(said["message"].as_str().unwrap().contains("doesn't have GitHub's API"), "{said}");
    }
    let (event, file) = env("GITHUB_EVENT_PATH").unwrap();
    assert!(file, "the event is a file");
    let event: serde_json::Value = serde_json::from_str(&event).unwrap();
    assert_eq!(
        (&event["ref"], &event["repository"]["full_name"], &event["sender"]["login"]),
        (&json!("refs/heads/main"), &json!("alice/app"), &json!("alice"))
    );

    // the runner downloads it with the job token: the repository's files at the root
    let http = reqwest::Client::new();
    let base = format!("{}/api/runner/v1/jobs/{}", srv.base, job.id.0);
    let get = |sha: &str| http.get(format!("{base}/actions/{sha}")).header("JOB-TOKEN", &job.token).send();
    let r = get(&v1).await.unwrap();
    assert_eq!(r.status(), 200);
    let body = r.bytes().await.unwrap();
    let mut tar = tar::Archive::new(zstd::stream::Decoder::new(&body[..]).unwrap());
    let names: Vec<String> = tar.entries().unwrap().map(|e| e.unwrap().path().unwrap().display().to_string()).collect();
    assert_eq!(names, ["action.yml"]);
    // only what the job pinned
    assert_eq!(get(&"0".repeat(40)).await.unwrap().status(), 404);
    assert_eq!(http.get(format!("{base}/actions/{v1}")).send().await.unwrap().status(), 403, "the job token");

    // an action an action uses: pinned now, once, and listed on the job page
    let post = |reference: String| {
        http.post(format!("{base}/actions")).header("JOB-TOKEN", &job.token).json(&json!({ "reference": reference })).send()
    };
    let full = format!("{}/alice/actions-hello@main", srv.base);
    let r = post(full.clone()).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<serde_json::Value>().await.unwrap(), json!({ "sha": v1 }));
    let r = post("actions/hello@v1".into()).await.unwrap();
    assert_eq!(r.json::<serde_json::Value>().await.unwrap(), json!({ "sha": v1 }), "the job's own pin");
    // refused: a sentence the runner logs
    let r = post("http://127.0.0.1:1/x/y@v1".into()).await.unwrap();
    assert_eq!(r.status(), 422);
    assert_eq!(r.text().await.unwrap(), "The repository at http://127.0.0.1:1/x/y is on an internal address.");
    // a function isn't asked for here
    assert_eq!(post("registry.example.com/f/x:1".into()).await.unwrap().status(), 400);

    let pins = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}", job.id.0)).await["actions"].clone();
    let url = format!("{}/alice/actions-hello", srv.base);
    assert_eq!(
        pins,
        json!([
            { "reference": "actions/hello@v1", "digest": v1, "kind": "action", "url": url, "nested": false },
            { "reference": full, "digest": v1, "kind": "action", "url": url, "nested": true },
        ])
    );

    // the admin area lists both, the workflow's and the one pinned as the job ran
    let root = srv.user("root2", true).await;
    let list = |search: &'static str| {
        let root = &root;
        async move { root.ok_get(&format!("/api/v1/admin/actions?search={search}")).await }
    };
    let all = list("").await;
    assert_eq!((&all["default_source"], &all["allowed_sources"]), (&json!("self:alice"), &json!([])));
    let mut found: Vec<_> = all["actions"].as_array().unwrap().iter().map(|a| (a["reference"].clone(), a["url"].clone())).collect();
    found.sort_by_key(|(r, _)| r.to_string());
    assert_eq!(found, [(json!("actions/hello@v1"), json!(url)), (json!(full), json!(url))]);
    // found by a project that uses it, every project counted, each with its own pin
    let blog = owner.ok_post("/api/v1/projects", json!({ "name": "blog" })).await["id"].as_i64().unwrap();
    let mut old = forgust_db::ci_actions::Use {
        reference: "actions/hello@v1".into(),
        kind: UseKind::Action,
        url: Some(url.clone()),
        digest: "0".repeat(40),
    };
    forgust_db::ci_actions::used(&srv.state.db, blog, std::slice::from_ref(&old)).await.unwrap();
    let hello = list("alice/blog").await["actions"].clone();
    assert_eq!(hello.as_array().unwrap().len(), 1, "{hello}");
    assert_eq!((&hello[0]["projects"], &hello[0]["allowed"], &hello[0]["kind"]), (&json!(2), &json!(true), &json!("action")));
    let used_by = |v: &serde_json::Value| -> std::collections::BTreeMap<String, String> {
        let each = v["used_by"].as_array().unwrap().iter();
        each.map(|p| (p["full_path"].as_str().unwrap().to_owned(), p["digest"].as_str().unwrap().to_owned())).collect()
    };
    assert_eq!(used_by(&hello[0]), [("alice/app".to_owned(), v1.clone()), ("alice/blog".to_owned(), "0".repeat(40))].into());
    // a new pin replaces the project's old one
    old.digest = "1".repeat(40);
    forgust_db::ci_actions::used(&srv.state.db, blog, &[old]).await.unwrap();
    assert_eq!(used_by(&list("alice/blog").await["actions"][0])["alice/blog"], "1".repeat(40));
    assert_eq!(list("nothing-like-it").await["actions"], json!([]));
    // not used for long: gone
    sqlx::query("UPDATE ci_action_uses SET last_used_at = now() - interval '91 days' WHERE project_id = $1")
        .bind(blog)
        .execute(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(forgust_db::ci_actions::forget_unused(&srv.state.db).await.unwrap(), 1);
    assert_eq!(list("alice/blog").await["actions"], json!([]));
    assert_eq!(owner.get("/api/v1/admin/actions").await.0, 403, "administrators only");

    // a reference too long to be listed is still a pipeline's
    let long: String = (1u64..260).map(|i| format!("{:016x}", i.wrapping_mul(0x9e37_79b9_7f4a_7c15))).collect();
    let ci = format!("on: push\njobs:\n  x:\n    runs-on: no-such-runner\n    steps:\n      - uses: actions/hello/{long}@v1\n");
    commit_file(&work, ".forgust/workflows/ci.yml", &ci, "long").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "HEAD:refs/heads/long"]).await);
    let errors: Option<String> = eventually("the long reference's pipeline", Duration::from_secs(20), || async {
        sqlx::query_scalar("SELECT yaml_errors FROM ci_pipelines WHERE ref LIKE '%long'").fetch_optional(&srv.state.db).await.unwrap()
    })
    .await;
    assert_eq!(errors, None);

    // a commit of a repository alice can't read, which the server knows
    // (another job pinned it): naming it with another URL gets that URL's
    // files, never the other repository's copy
    let bob = srv.user("bob", false).await;
    bob.ok_post("/api/v1/projects", json!({ "name": "secret", "visibility": "private" })).await;
    let secret = srv.work_dir("secret");
    must(git(&secret, &["init", "-q", "-b", "main"]).await);
    commit_file(&secret, "action.yml", "name: secret\n", "s").await;
    must(git(&secret, &["push", "-q", &srv.http_url("bob", "bob/secret"), "main"]).await);
    let s = git(&secret, &["rev-parse", "HEAD"]).await.stdout.trim().to_owned();
    forgust_db::ci_actions::repo_fetched(&srv.state.db, &format!("{}/bob/secret", srv.base), &s, 10).await.unwrap();
    let r = post(format!("http://127.0.0.1:1/x/y@{s}")).await.unwrap();
    assert_eq!(r.json::<serde_json::Value>().await.unwrap(), json!({ "sha": s }));
    let r = get(&s).await.unwrap();
    assert_eq!(r.status(), 502);
    assert!(r.text().await.unwrap().contains("http://127.0.0.1:1/x/y is on an internal address"));

    release.notify_one();
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

/// The admin area marks what a new pipeline would be refused by the sources set
/// now, wherever it came from when it was used.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn actions_no_longer_allowed_are_marked(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.ci.actions_default = "https://github.com".into();
        c.ci.action_sources = vec!["forge.example.com/mirrors".into(), "registry.example.com".into()];
    })
    .await;
    let root = srv.user("root2", true).await;
    let project = root.ok_post("/api/v1/projects", json!({ "name": "app" })).await["id"].as_i64().unwrap();
    let was = |reference: &str, kind: UseKind, url: Option<&str>| forgust_db::ci_actions::Use {
        reference: reference.into(),
        kind,
        url: url.map(Into::into),
        digest: "0".repeat(40),
    };
    let uses = [
        // from the mirror then, from github.com now
        was("actions/hello@v1", UseKind::Action, Some("https://forge.example.com/mirrors/actions-hello")),
        was("https://forge.example.com/mirrors/x@v1", UseKind::Action, Some("https://forge.example.com/mirrors/x")),
        was("docker://alpine:3", UseKind::Image, None),
        // the same image, run by an action: its choice isn't checked
        was("docker://alpine:3", UseKind::ActionImage, None),
        was("registry.example.com/lint:1", UseKind::Function, None),
        was("ghcr.io/acme/lint:1", UseKind::Function, None),
    ];
    forgust_db::ci_actions::used(&srv.state.db, project, &uses).await.unwrap();
    let list = root.ok_get("/api/v1/admin/actions").await;
    let allowed: std::collections::BTreeMap<_, _> = list["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (format!("{} {}", a["kind"].as_str().unwrap(), a["reference"].as_str().unwrap()), a["allowed"].as_bool().unwrap()))
        .collect();
    let expected = [
        ("action actions/hello@v1", false),
        ("action https://forge.example.com/mirrors/x@v1", true),
        ("image docker://alpine:3", false),
        ("action_image docker://alpine:3", true),
        ("function registry.example.com/lint:1", true),
        ("function ghcr.io/acme/lint:1", false),
    ];
    assert_eq!(allowed, expected.map(|(k, v)| (k.to_owned(), v)).into());
}

/// Where actions can't come from fails the pipeline at once, saying why.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn actions_from_nowhere_fail_the_pipeline(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.ci.actions_default = String::new()).await;
    let owner = srv.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    let project = p["id"].as_i64().unwrap();
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let db = srv.state.db.clone();
    let err = |n: usize| {
        let db = db.clone();
        async move {
            let rows: Vec<Option<String>> = sqlx::query_scalar("SELECT yaml_errors FROM ci_pipelines WHERE project_id = $1 ORDER BY id")
                .bind(project)
                .fetch_all(&db)
                .await
                .unwrap();
            assert_eq!(rows.len(), n, "{rows:?}");
            rows[n - 1].clone().unwrap_or_default()
        }
    };
    // full URLs only: the error gives the one to write
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  x:\n    steps: [{ uses: \"astral-sh/setup-uv@v6\" }]\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "bare").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(
        err(1).await,
        ".forgust/workflows/ci.yml: `uses: astral-sh/setup-uv@v6`: this instance takes actions by their full URL, \
         e.g. `uses: https://github.com/astral-sh/setup-uv@v6`"
    );
    // an internal address, never contacted
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let ci = format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  x:\n    steps: [{{ uses: \"http://127.0.0.1:{port}/x/y@v1\" }}]\n");
    commit_file(&work, ".forgust/workflows/ci.yml", &ci, "internal").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(
        err(2).await,
        format!(
            ".forgust/workflows/ci.yml: `uses: http://127.0.0.1:{port}/x/y@v1`: the repository at http://127.0.0.1:{port}/x/y is on an internal address"
        )
    );
    let accepted = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(accepted.is_err(), "nothing connected to it");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_job_that_cant_be_prepared_says_why_in_its_log(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    let executor = std::sync::Arc::new(FakeExecutor::new());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(RunnerConfig::load(&cfg_path).unwrap(), Some(executor), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(5), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    // a cache key hashing more files than it may: known only when the job is prepared
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    std::fs::create_dir_all(work.join("many")).unwrap();
    for i in 0..1001 {
        std::fs::write(work.join(format!("many/{i}.lock")), i.to_string()).unwrap();
    }
    must(git(&work, &["add", "many"]).await);
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  build:\n    cache: { key: { files: ['many/*.lock'] }, paths: [out] }\n    steps: [{ run: echo hi }]\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);

    let build = eventually("the job to fail", Duration::from_secs(20), || async {
        let b: Option<(i64, String)> = sqlx::query_as("SELECT id, status FROM ci_builds WHERE project_id = $1")
            .bind(project)
            .fetch_optional(&srv.state.db)
            .await
            .unwrap();
        b.filter(|b| b.1 == "failed").map(|b| b.0)
    })
    .await;
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{build}/trace")).await;
    let log = plain_log(trace["content"].as_str().unwrap());
    assert!(log.contains("ERROR: the patterns of a cache key match more than 1000 files: narrow them"), "{log}");

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner).await.unwrap().unwrap().unwrap();
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_cache_is_shared_only_when_another_runner_could_use_it(pool: sqlx::PgPool) {
    use forgust_runner_protocol::transfer::{CACHE_LOCAL_HEADER, JOB_TOKEN_HEADER, scoped_cache_key};
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, project, executor, stop, runner, _dir) = paused_job(&srv, &owner).await;
    let job = executor.seen.lock().unwrap()[0].clone();
    let protected: bool = sqlx::query_scalar("SELECT protected FROM ci_pipelines").fetch_one(&srv.state.db).await.unwrap();
    let http = reqwest::Client::new();
    let upload = || {
        http.post(format!("{}/api/runner/v1/jobs/{}/uploads", srv.base.trim_end_matches('/'), job.id))
            .header(JOB_TOKEN_HEADER, &job.token)
            .json(&json!({"kind": "cache", "key": scoped_cache_key("deps", protected), "size": 4, "sha256": "00"}))
            .send()
    };
    let kept_here = |r: &reqwest::Response| r.status() == 204 && r.headers().contains_key(CACHE_LOCAL_HEADER);

    // the project's only runner: its caches stay on its host
    assert!(kept_here(&upload().await.unwrap()));

    // another project's runner, or a paused one of this project, couldn't take its jobs
    let other = owner.ok_post("/api/v1/projects", json!({ "name": "other" })).await["id"].as_i64().unwrap();
    standby_runner(&srv, &owner, other).await;
    let standby = standby_runner(&srv, &owner, project).await;
    owner.ok_put(&format!("/api/v1/runners/{standby}"), json!({ "paused": true })).await;
    assert!(kept_here(&upload().await.unwrap()));

    // one that could, connected or not: the server takes it
    owner.ok_put(&format!("/api/v1/runners/{standby}"), json!({ "paused": false })).await;
    assert_eq!(upload().await.unwrap().status(), 201);

    executor.release.notify_one();
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), runner).await.unwrap().unwrap().unwrap();
}

/// A runner whose only executor is the shell (as the test's own user: a
/// real one switches to `[shell] user`, which takes root) runs the jobs
/// without an image its tags allow: on this host, in a directory of its
/// own, its checkout from the runner's mirror, its artifacts uploaded. What
/// its steps left running is killed when it ends, and its directory goes.
/// A job with an image is never sent to it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn jobs_without_an_image_run_on_the_hosts_shell(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    let project = p["id"].as_i64().unwrap();
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": "bench", "tags": ["bench"] })).await;
    let (runner_id, token) = (r["id"].as_i64().unwrap(), r["token"].as_str().unwrap().to_owned());

    let dir = tempfile::tempdir().unwrap();
    let runner = ShellRunner::start(&srv, runner_id, &token, dir.path()).await;

    let pid_file = dir.path().join("left-running.pid");
    let workflow = format!(
        r#"on: push
jobs:
  host:
    runs-on: [bench]
    checkout: {{ depth: 1 }}
    steps:
      - run: |
          echo "head=$(git rev-parse HEAD) user=$(id -un)"
          echo "ws=$PWD tmp=$TMPDIR"
          test ! -e .forgust-seed.git && echo no-seed-left
          echo built > out.txt
          sleep 600 &
          echo $! > {pid}
    artifacts: {{ paths: [out.txt] }}
  in-a-container:
    runs-on: [bench]
    image: alpine
    steps: [{{ run: echo never here }}]
"#,
        pid = pid_file.display()
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    wait_jobs(&srv.state).await;

    let builds = || async {
        let ids: Vec<i64> =
            sqlx::query_scalar("SELECT id FROM ci_pipelines WHERE project_id = $1").bind(project).fetch_all(&srv.state.db).await.unwrap();
        forgust_db::ci::builds_of_pipeline(&srv.state.db, *ids.first()?).await.ok()
    };
    let host = eventually("the host job to end", Duration::from_secs(60), || async {
        builds().await?.into_iter().find(|b| b.name == "host" && forgust_server::ci::pipeline::is_complete(&b.status))
    })
    .await;
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", host.id)).await;
    let log = plain_log(trace["content"].as_str().unwrap());
    assert_eq!(host.status, "success", "{log}");
    let me = String::from_utf8(std::process::Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
    assert!(log.contains(&format!("head={head} user={}", me.trim())), "{log}");
    assert!(log.contains("came from the runner's mirror"), "{log}");
    assert!(log.contains("no-seed-left"), "{log}");
    let job_dir = dir.path().join("builds").join(host.id.to_string());
    assert!(log.contains(&format!("ws={} tmp={}", job_dir.join("workspace").display(), job_dir.join("tmp").display())), "{log}");
    let artifacts = forgust_db::ci::artifacts_of_build(&srv.state.db, host.id).await.unwrap();
    assert!(artifacts.iter().any(|a| a.file_type == "archive"), "{artifacts:?}");

    // what it left running is killed, its directory removed
    let pid = std::fs::read_to_string(&pid_file).unwrap().trim().to_owned();
    eventually("the left-running process to be killed", Duration::from_secs(10), || async {
        (!std::path::Path::new(&format!("/proc/{pid}")).exists()).then_some(())
    })
    .await;
    eventually("the job's directory to go", Duration::from_secs(10), || async { (!job_dir.exists()).then_some(()) }).await;

    // the job with an image waits for a runner that runs images
    let other = builds().await.unwrap().into_iter().find(|b| b.name == "in-a-container").unwrap();
    assert_eq!((other.status.as_str(), other.runner_id), ("pending", None));
    // and its page says why: its tagged runner has no Docker
    let page = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}", other.id)).await;
    assert_eq!(page["pending_reason"], "no_image_executor", "{page}");

    runner.stop().await;
}

/// A job whose log waits on the database holds back neither the other jobs'
/// logs nor the jobs to hand out, even once it has ended; its own is whole, in
/// order, once it's written, and its end comes after.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_log_slow_to_store_holds_back_no_other_job(pool: sqlx::PgPool) {
    use common::scripted_runner::{Outcome, instance_runner, job_settled};
    // heartbeats too come while the job is held
    let srv = TestServer::start_with(pool, |c| c.ci.runner_heartbeat_secs = 1).await;
    let owner = srv.user("alice", true).await;
    let mut runner = instance_runner(&srv, &owner, &[], true).await;
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  t: { checkout: false, steps: [{ run: echo }] }\n";
    let mut projects = vec![];
    for name in ["slow", "other"] {
        projects.push(owner.ok_post("/api/v1/projects", json!({ "name": name })).await["id"].as_i64().unwrap());
    }
    let push = async |name: &str| {
        let work = srv.work_dir(name);
        must(git(&work, &["init", "-q", "-b", "main"]).await);
        commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
        must(git(&work, &["push", "-q", &srv.http_url("alice", &format!("alice/{name}")), "main"]).await);
    };

    push("slow").await;
    let slow = runner.next().await;
    let slow_id = slow.job.id.0;
    let size = async |id: i64| -> i64 {
        sqlx::query_scalar("SELECT trace_size FROM ci_builds WHERE id = $1").bind(id).fetch_one(&srv.state.db).await.unwrap()
    };
    slow.line("started");
    let started = eventually("its first line", Duration::from_secs(10), || async { Some(size(slow_id).await).filter(|s| *s > 0) }).await;
    // nothing is written to the job while this holds it
    let mut lock = srv.state.db.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM ci_builds WHERE id = $1 FOR UPDATE").bind(slow_id).execute(&mut *lock).await.unwrap();
    let line = |n: usize| format!("line {n} {}", "x".repeat(1000));
    for n in 0..500 {
        slow.line(&line(n));
    }

    slow.finish(Outcome::Success);

    tokio::time::sleep(Duration::from_millis(1500)).await;
    // meanwhile another is given to the runner, logs and ends
    push("other").await;
    let other = runner.next().await;
    let other_id = other.job.id.0;
    other.line("the other job's line");
    other.finish(Outcome::Success);
    tokio::time::timeout(Duration::from_secs(20), job_settled(&srv, other_id)).await.unwrap();
    assert!(size(other_id).await > 0);
    assert_eq!(size(slow_id).await, started);

    lock.rollback().await.unwrap();
    job_settled(&srv, slow_id).await;
    let trace = owner.ok_get(&format!("/api/v1/projects/{}/jobs/{slow_id}/trace", projects[0])).await;
    let log = plain_log(trace["content"].as_str().unwrap());
    let want: Vec<String> = (0..500).map(line).collect();
    assert_eq!(log.lines().filter(|l| l.starts_with("line ")).collect::<Vec<_>>(), want);
    runner.stop().await;
}

/// What a runner sends again of a log is passed over, whatever part of it
/// the server has; a gap is refused.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_log_sent_again_is_written_once(pool: sqlx::PgPool) {
    use forgust_db::ci::Append;
    use forgust_server::ci::trace::append;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, project, executor, stop, runner, _dir) = paused_job(&srv, &owner).await;
    let b = the_build(&srv).await;
    let start = b.trace_size;
    // (where from the start, what, the size after)
    for (at, data, size) in [
        (0, "abc", 3),
        // sent again, with more, without, in part
        (0, "abcdef", 6),
        (0, "abcdef", 6),
        (2, "cd", 6),
        // a piece is missing
        (7, "h", 6),
        (6, "g\n", 8),
    ] {
        let r = append(&srv.state, b.id, start + at, data.as_bytes(), |_| true).await.unwrap().unwrap().0;
        let (Append::Ok(got) | Append::RangeMismatch(got)) = r;
        assert_eq!(got - start, size, "{data} at {at}");
    }
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", b.id)).await;
    assert!(trace["content"].as_str().unwrap().ends_with("abcdefg\n"), "{trace}");

    executor.release.notify_one();
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), runner).await.unwrap().unwrap().unwrap();
}

/// A server at plain http, without a proxy: nobody reaches its `external_url`
/// here, so all a runner and its jobs do goes over the TLS of its port.
async fn tls_server(pool: sqlx::PgPool) -> (TestServer, String) {
    let srv = TestServer::start_with(pool, |c| {
        c.server.external_url = "http://forge.invalid:8080".into();
        c.server.runner_tls_url = "https://localhost:{port}".into();
    })
    .await;
    let url = srv.state.cfg.runner_tls_url();
    (srv, url)
}

/// The key exchange a client with `tls` ends up with.
async fn key_exchange(url: &str, tls: rustls::ClientConfig) -> std::io::Result<rustls::NamedGroup> {
    let tcp = tokio::net::TcpStream::connect(url.trim_start_matches("https://")).await?;
    let c = tokio_rustls::TlsConnector::from(std::sync::Arc::new(tls)).connect("localhost".try_into().unwrap(), tcp).await?;
    Ok(c.get_ref().1.negotiated_key_exchange_group().unwrap().name())
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_runner_knows_the_tls_listener_by_its_token(pool: sqlx::PgPool) {
    use forgust_runner_protocol::auth::{pinned_token, split_token};
    let (srv, url) = tls_server(pool).await;
    let owner = srv.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    let runners = format!("/api/v1/projects/{}/runners", p["id"]);
    let r = owner.ok_post(&runners, json!({ "description": "tls" })).await;
    let (runner_id, token) = (r["id"].as_i64().unwrap(), r["token"].as_str().unwrap());
    assert_eq!(r["url"], url);
    let (secret, fingerprint) = split_token(token);
    assert_eq!(fingerprint.as_deref(), Some(srv.state.runner_ca.fingerprint().as_str()));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let register = |token: String, url: String| {
        let path = path.clone();
        async move { forgust_runner::register::register(&path, &url, &token, None).await }
    };
    // another authority: refused, and the token never left (it still works below)
    let e = register(pinned_token(&secret, &"0".repeat(64)), url.clone()).await.unwrap_err().to_string();
    assert!(e.contains("fingerprint differs"), "{e}");
    // without the fingerprint, the authority is unknown
    assert!(register(secret.clone(), url.clone()).await.is_err());
    // in clear, to another machine
    let e = register(secret, "http://forge.invalid:8080".into()).await.unwrap_err().to_string();
    assert!(e.contains("plain http"), "{e}");
    let cfg = register(token.to_owned(), url.clone()).await.unwrap();
    assert_eq!(cfg.runner_id, runner_id);

    // post-quantum for a runner; an image's older git still gets in
    let pem = srv.state.runner_ca.pem().as_bytes();
    assert_eq!(key_exchange(&url, forgust_runner::tls::pinned(pem).unwrap()).await.unwrap(), rustls::NamedGroup::X25519MLKEM768);
    let mut classical = rustls::crypto::aws_lc_rs::default_provider();
    classical.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519];
    let mut roots = rustls::RootCertStore::empty();
    use rustls_pki_types::pem::PemObject;
    roots.add(rustls_pki_types::CertificateDer::from_pem_slice(pem).unwrap()).unwrap();
    let classical = rustls::ClientConfig::builder_with_provider(classical.into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    assert_eq!(key_exchange(&url, classical).await.unwrap(), rustls::NamedGroup::X25519);

    // the registry's token service is named where it was asked, not in clear
    let tls = forgust_runner::tls::pinned(pem).unwrap();
    let http = reqwest::Client::builder().tls_backend_preconfigured(tls).build().unwrap();
    let r = http.get(format!("{url}/v2/")).send().await.unwrap();
    let asked = r.headers()["www-authenticate"].to_str().unwrap();
    assert!(asked.starts_with(&format!("Bearer realm=\"{url}/jwt/auth\"")), "{asked}");
    // so is a repository's clone URL, which an action's git sends its token to
    owner.ok_post("/api/v1/projects", json!({ "name": "open", "visibility": "public" })).await;
    let r = http.get(format!("{url}/api/v3/repos/alice/open")).send().await.unwrap();
    let repo: serde_json::Value = r.json().await.unwrap();
    assert_eq!(repo["clone_url"], format!("{url}/alice/open.git"), "{repo}");
    assert_eq!(repo["html_url"], "http://forge.invalid:8080/alice/open");
}

/// Connections that say nothing hold up nobody, on the port http and TLS share.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn silent_connections_do_not_block_the_port(pool: sqlx::PgPool) {
    use tokio::io::AsyncWriteExt;
    let (srv, url) = tls_server(pool).await;
    let addr = url.trim_start_matches("https://");
    let mut held = Vec::new();
    for n in 0..300 {
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        // most stop in the middle of a handshake
        if n % 10 != 0 {
            c.write_all(&[0x16]).await.unwrap();
        }
        held.push(c);
    }
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured(forgust_runner::tls::pinned(srv.state.runner_ca.pem().as_bytes()).unwrap())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    for base in [&srv.base, &url] {
        assert!(http.get(format!("{base}/health")).send().await.unwrap().status().is_success(), "{base}");
    }
}

/// A runner registered before, in clear: `trust` moves it, with the key it has.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_registered_runner_moves_to_tls(pool: sqlx::PgPool) {
    let (srv, url) = tls_server(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let secret = forgust_runner_protocol::auth::split_token(&token).0;
    forgust_runner::register::register(&path, &srv.base, &secret, None).await.unwrap();
    assert!(forgust_runner::tls::trust(&path, &url, &"0".repeat(64)).await.is_err());
    forgust_runner::tls::trust(&path, &url, &srv.state.runner_ca.fingerprint()).await.unwrap();
    let cfg = RunnerConfig::load(&path).unwrap();
    assert_eq!((cfg.url.as_str(), cfg.ca_file.as_deref()), (url.as_str(), Some(dir.path().join("server-ca.pem").as_path())));
    let runner = tokio::spawn(forgust_runner::connection::run(cfg, std::future::pending()));
    eventually("the runner to connect", Duration::from_secs(10), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;
    runner.abort();
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn jobs_reach_the_tls_listener_too(pool: sqlx::PgPool) {
    let (srv, url) = tls_server(pool).await;
    let owner = srv.user("alice", false).await;
    let project = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await["id"].as_i64().unwrap();
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": "bench", "tags": ["bench"] })).await;
    let (runner_id, token) = (r["id"].as_i64().unwrap(), r["token"].as_str().unwrap().to_owned());
    let dir = tempfile::tempdir().unwrap();
    let runner = ShellRunner::start_at(&srv, &url, runner_id, &token, dir.path()).await;

    // a function of the server's own registry, named by its plain http host
    let func = "spec:\n  inputs:\n    who: { type: string }\n---\nexec:\n  command: [echo, \"hello ${{ inputs.who }}\"]\n";
    push_image(&srv.base, "alice", "alice/app/greet", "1", &[tar_layer(&[("func.yml", func, 0o644)])]).await;

    // the steps' own git too, not only the checkout
    let workflow = r#"on: push
jobs:
  host:
    runs-on: [bench]
    checkout: { depth: 1, lfs: true }
    steps:
      - run: |
          echo "lfs=$(cat big.bin)"
          echo "api=$CI_API_V4_URL"
          git ls-remote "$CI_REPOSITORY_URL" HEAD > /dev/null && echo steps-git-ok
          curl -sf --cacert "$CI_SERVER_TLS_CA_FILE" "$CI_SERVER_URL/health" && echo steps-curl-ok
          echo built > out.txt
      - uses: forge.invalid:8080/alice/app/greet:1
        with: { who: tls }
    artifacts: { paths: [out.txt] }
"#;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", workflow, "ci").await;
    // pushed over TLS, its LFS file too: at `external_url`, nothing would take it
    let ca = dir.path().join("server-ca.pem");
    must(git(&work, &["config", "http.sslCAInfo", ca.to_str().unwrap()]).await);
    must(git(&work, &["lfs", "install", "--local"]).await);
    must(git(&work, &["lfs", "track", "*.bin"]).await);
    must(git(&work, &["add", ".gitattributes"]).await);
    commit_file(&work, "big.bin", "not a pointer", "a file in LFS").await;
    let to = format!("https://alice:{}@{}/alice/app.git", password("alice"), url.trim_start_matches("https://"));
    must(git(&work, &["remote", "add", "origin", &to]).await);
    must(git(&work, &["push", "-q", "origin", "main"]).await);
    wait_jobs(&srv.state).await;
    let host = eventually("the job to end", Duration::from_secs(60), || async {
        let id: i64 =
            sqlx::query_scalar("SELECT id FROM ci_pipelines WHERE project_id = $1").bind(project).fetch_one(&srv.state.db).await.ok()?;
        let builds = forgust_db::ci::builds_of_pipeline(&srv.state.db, id).await.ok()?;
        builds.into_iter().find(|b| forgust_server::ci::pipeline::is_complete(&b.status))
    })
    .await;
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", host.id)).await;
    let log = plain_log(trace["content"].as_str().unwrap());
    assert_eq!(host.status, "success", "{log}");
    for want in
        [&format!("api={url}/api/v4"), "came from the runner's mirror", "steps-git-ok", "steps-curl-ok", "hello tls", "lfs=not a pointer"]
    {
        assert!(log.contains(want), "{want}: {log}");
    }
    let artifacts = forgust_db::ci::artifacts_of_build(&srv.state.db, host.id).await.unwrap();
    assert!(artifacts.iter().any(|a| a.file_type == "archive"), "{artifacts:?}");
    runner.stop().await;
}
