//! Managing runners: resetting a Forgust runner's token unregisters it,
//! deleting one ends its connection, its status before it first connects,
//! and editing a runner without `paused` keeps it.

mod common;

use std::time::Duration;

use common::*;
use forgust_runner::config::Config as RunnerConfig;
use serde_json::json;

/// Register a Forgust runner in a new directory; returns its config path (and the directory).
async fn register(srv: &TestServer, token: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    forgust_runner::register::register(&cfg_path, &srv.base, token, Some("ci-1".into())).await.unwrap();
    (dir, cfg_path)
}

/// Run the runner of `cfg_path` until it stops by itself.
fn run(cfg_path: &std::path::Path) -> tokio::task::JoinHandle<anyhow::Result<()>> {
    tokio::spawn(forgust_runner::connection::run(RunnerConfig::load(cfg_path).unwrap(), std::future::pending()))
}

async fn connected(srv: &TestServer, runner_id: i64) {
    eventually("the runner to connect", Duration::from_secs(5), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;
}

/// The runner, once disconnected, is refused for good: its task ends.
async fn refused(srv: &TestServer, runner_id: i64, task: tokio::task::JoinHandle<anyhow::Result<()>>) {
    let err =
        tokio::time::timeout(Duration::from_secs(20), task).await.expect("the runner to be disconnected and refused").unwrap().unwrap_err();
    assert!(err.to_string().contains("unknown runner or wrong key"), "{err}");
    assert!(!srv.state.forgust_runners.is_connected(runner_id));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn reset_token_unregisters_a_forgust_runner(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let (_dir, cfg_path) = register(&srv, &token).await;

    // registered, not yet connected: never contacted (not offline)
    let r = owner.ok_get(&format!("/api/v1/runners/{runner_id}")).await;
    assert_eq!((r["runner_type"].as_str(), r["status"].as_str()), (Some("forgust"), Some("never_contacted")), "{r}");

    let task = run(&cfg_path);
    connected(&srv, runner_id).await;

    let reset = owner.ok_post(&format!("/api/v1/runners/{runner_id}/reset_token"), json!({})).await;
    let new_token = reset["token"].as_str().unwrap().to_owned();
    // its connection ends, and its key no longer connects
    refused(&srv, runner_id, task).await;

    // unregistered: no key, no machine, never contacted
    let r = owner.ok_get(&format!("/api/v1/runners/{runner_id}")).await;
    assert_eq!((r["runner_type"].as_str(), r["status"].as_str()), (Some("gitlab"), Some("never_contacted")), "{r}");
    assert_eq!(r["managers"], json!([]));
    assert_eq!(forgust_db::ci::forgust_runner_key(&srv.state.db, runner_id).await.unwrap(), None);

    // the new token registers a new machine
    let (_dir2, cfg_path2) = register(&srv, &new_token).await;
    assert_eq!(RunnerConfig::load(&cfg_path2).unwrap().runner_id, runner_id);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(forgust_runner::connection::run(RunnerConfig::load(&cfg_path2).unwrap(), async {
        let _ = stopped.await;
    }));
    connected(&srv, runner_id).await;
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap().unwrap();
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_reset_forgust_runner_can_become_a_gitlab_runner(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let _registered = register(&srv, &token).await;
    let reset = owner.ok_post(&format!("/api/v1/runners/{runner_id}/reset_token"), json!({})).await;
    let new_token = reset["token"].as_str().unwrap();
    let (status, v) = Client::new(&srv.base).post("/api/v4/runners/verify", json!({ "token": new_token, "system_id": "s_1" })).await;
    assert_eq!((status, v["id"].as_i64()), (200, Some(runner_id)));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_gitlab_runner_api_refuses_a_forgust_runner(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let _registered = register(&srv, &token).await;
    // a token that would match a Forgust runner (its own is spent; say one leaked
    // in some other way): gitlab-runner still gets nothing
    sqlx::query("UPDATE ci_runners SET token_hash = $2 WHERE id = $1")
        .bind(runner_id)
        .bind(forgust_server::crypto::token_hash(&token))
        .execute(&srv.state.db)
        .await
        .unwrap();
    let anon = Client::new(&srv.base);
    for (path, body) in [
        ("/api/v4/runners/verify", json!({ "token": token, "system_id": "s_1" })),
        ("/api/v4/jobs/request", json!({ "token": token, "system_id": "s_1" })),
        ("/api/v4/runners/reset_authentication_token", json!({ "token": token })),
    ] {
        let (status, v) = anon.post(path, body).await;
        assert_eq!(status, 403, "{path}: {v}");
    }
    assert_eq!(forgust_db::ci::runner_type(&srv.state.db, runner_id).await.unwrap(), Some(forgust_db::ci::RunnerType::Forgust));
    assert!(forgust_db::ci::managers(&srv.state.db, runner_id).await.unwrap().iter().all(|m| m.system_id == "forgust-runner"));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn deleting_a_forgust_runner_ends_its_connection(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let (_dir, cfg_path) = register(&srv, &token).await;
    let task = run(&cfg_path);
    connected(&srv, runner_id).await;

    let (status, _) = owner.delete(&format!("/api/v1/runners/{runner_id}")).await;
    assert_eq!(status, 200);
    refused(&srv, runner_id, task).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn editing_without_paused_keeps_it(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, _) = project_runner(&owner, "r").await;
    let path = format!("/api/v1/runners/{runner_id}");
    assert_eq!(owner.ok_get(&path).await["paused"], false);

    let r = owner.ok_put(&path, json!({ "description": "r", "paused": true })).await;
    assert_eq!(r["paused"], true);
    // an edit that doesn't say: still paused
    let r = owner.ok_put(&path, json!({ "description": "renamed", "maximum_timeout_secs": 3630 })).await;
    assert_eq!(
        (r["paused"].as_bool(), r["description"].as_str(), r["maximum_timeout_secs"].as_i64()),
        (Some(true), Some("renamed"), Some(3630))
    );
    let r = owner.ok_put(&path, json!({ "description": "renamed", "paused": false })).await;
    assert_eq!(r["paused"], false);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_refused_registration_keeps_no_new_key(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("runner.key");
    // a key already there (another config's) is left alone
    forgust_runner::key::RunnerKey::generate().save(&key_path).unwrap();
    let before = std::fs::read(&key_path).unwrap();
    let err = forgust_runner::register::register(&dir.path().join("config.toml"), &srv.base, "glrt-nope", None).await.unwrap_err();
    assert!(err.to_string().contains("unknown or already used runner token"), "{err}");
    assert_eq!(std::fs::read(&key_path).unwrap(), before);
    let files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(files, ["runner.key"]);

    // a directory it can't write: refused before the token is spent
    let owner = srv.user("alice", false).await;
    let (_, _, token) = project_runner(&owner, "forgust").await;
    let ro = dir.path().join("ro");
    std::fs::create_dir(&ro).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(ro.join("probe"), b"").is_ok() {
        return; // root writes anywhere
    }
    let err = forgust_runner::register::register(&ro.join("config.toml"), &srv.base, &token, None).await.unwrap_err();
    assert!(format!("{err:#}").contains("saving the runner's key"), "{err:#}");
    let _ = register(&srv, &token).await; // the token still works
}
