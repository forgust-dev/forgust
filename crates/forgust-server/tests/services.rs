//! Against real backing services (compose.dev.yml): S3 for the blob store
//! (maxio), SMTP for email (mailpit) and OpenBao. Each test skips when its service is
//! not reachable, except in CI (`CI` set), where that is a failure.
//!
//! | Variable | Default |
//! | --- | --- |
//! | `FORGUST_TEST_S3_ENDPOINT` | `http://127.0.0.1:9010` |
//! | `FORGUST_TEST_S3_BUCKET` / `_ACCESS_KEY` / `_SECRET_KEY` | `forgust` / `forgust` / `forgust-secret` |
//! | `FORGUST_TEST_SMTP_URL` | `smtp://127.0.0.1:1026` |
//! | `FORGUST_TEST_MAILPIT_API` | `http://127.0.0.1:8026/api/v1` |
//! | `FORGUST_TEST_OPENBAO` | `http://127.0.0.1:8210` (a dev server, root token `root`) |

mod common;

use std::time::Duration;

use bytes::Bytes;
use common::*;
use forgust_server::blob::{BlobStore, ObjectStoreBlobs};
use forgust_server::config::Config;
use futures::StreamExt;
use serde_json::{Value, json};

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// Whether the service answers; outside CI a missing service skips the test.
async fn available(name: &str, url: &str) -> bool {
    let up = reqwest::Client::builder().timeout(Duration::from_secs(3)).build().unwrap().get(url).send().await.is_ok();
    if !up {
        if std::env::var_os("CI").is_some() {
            panic!("{name} is not reachable at {url} (start it: docker compose -f compose.dev.yml up -d)");
        }
        eprintln!("skipping: {name} not reachable at {url} (docker compose -f compose.dev.yml up -d)");
    }
    up
}

fn s3_config(c: &mut Config) {
    c.blobs.backend = "s3".into();
    c.blobs.s3_endpoint = env("FORGUST_TEST_S3_ENDPOINT", "http://127.0.0.1:9010");
    c.blobs.s3_bucket = env("FORGUST_TEST_S3_BUCKET", "forgust");
    c.blobs.s3_access_key_id = env("FORGUST_TEST_S3_ACCESS_KEY", "forgust");
    c.blobs.s3_secret_access_key = env("FORGUST_TEST_S3_SECRET_KEY", "forgust-secret");
    c.blobs.s3_allow_http = true;
}

fn unique(prefix: &str) -> String {
    format!("{prefix}{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

#[tokio::test]
async fn blob_store_on_s3() {
    if !available("S3", &env("FORGUST_TEST_S3_ENDPOINT", "http://127.0.0.1:9010")).await {
        return;
    }
    let mut cfg = Config::default();
    s3_config(&mut cfg);
    let blobs = ObjectStoreBlobs::from_config(&cfg).unwrap();
    assert_eq!(blobs.backend(), "s3");
    let key = format!("tests/{}", unique("obj-"));

    // streamed (multipart) upload of more than one part
    let data: Vec<u8> = (0..12_000_000u32).map(|i| (i % 253) as u8).collect();
    let chunks: Vec<std::io::Result<Bytes>> = data.chunks(1 << 20).map(|c| Ok(Bytes::copy_from_slice(c))).collect();
    let n = blobs.put_stream(&key, futures::stream::iter(chunks).boxed()).await.unwrap();
    assert_eq!(n, data.len() as u64);
    assert_eq!(blobs.size(&key).await.unwrap(), Some(data.len() as u64));
    let (size, mut s) = blobs.get(&key).await.unwrap().unwrap();
    assert_eq!(size, data.len() as u64);
    let mut got = Vec::new();
    while let Some(c) = s.next().await {
        got.extend_from_slice(&c.unwrap());
    }
    assert_eq!(got, data);

    // ranged reads (artifact browsing reads zip directories this way)
    assert_eq!(blobs.get_range(&key, 1_000_000, 1_000_010).await.unwrap().as_ref(), &data[1_000_000..1_000_010]);
    let mut part = Vec::new();
    let mut s = blobs.get_range_stream(&key, 5, 2_000_005).await.unwrap();
    while let Some(c) = s.next().await {
        part.extend_from_slice(&c.unwrap());
    }
    assert_eq!(part, &data[5..2_000_005]);

    // presigned GET works without credentials
    let url = blobs.presigned_get(&key, Duration::from_secs(60)).await.unwrap().expect("S3 signs URLs");
    let r = reqwest::get(url).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.bytes().await.unwrap().len(), data.len());

    let moved = format!("{key}-moved");
    blobs.rename(&key, &moved).await.unwrap();
    assert_eq!(blobs.size(&key).await.unwrap(), None);
    blobs.put_bytes(&key, Bytes::from_static(b"small")).await.unwrap();
    assert_eq!(blobs.size(&key).await.unwrap(), Some(5));
    for k in [&key, &moved] {
        blobs.delete(k).await.unwrap();
        assert!(blobs.get(k).await.unwrap().is_none());
    }
}

/// Git LFS with the objects in S3: the push goes through Forgust, downloads
/// through presigned URLs.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn lfs_on_s3(pool: sqlx::PgPool) {
    if !has("git-lfs") {
        eprintln!("skipping: git-lfs not installed");
        return;
    }
    if !available("S3", &env("FORGUST_TEST_S3_ENDPOINT", "http://127.0.0.1:9010")).await {
        return;
    }
    let srv = TestServer::start_with(pool, s3_config).await;
    assert_eq!(srv.state.blobs.backend(), "s3");
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    let work = srv.work_dir("lfs-s3");
    seed_repo(&work).await;
    must(git(&work, &["lfs", "install", "--local"]).await);
    must(git(&work, &["lfs", "track", "*.bin"]).await);
    // unique content: objects are content-addressed and the bucket is shared
    let mut data: Vec<u8> = unique("lfs-").into_bytes();
    data.extend((0..300_000u32).map(|i| (i * 13 % 251) as u8));
    std::fs::write(work.join("weights.bin"), &data).unwrap();
    must(git(&work, &["add", ".gitattributes", "weights.bin"]).await);
    must(git(&work, &["commit", "-q", "-m", "weights"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;

    let b = owner.ok_get(&format!("/api/v1/projects/{proj}/repository/blob?ref=main&path=weights.bin")).await;
    assert_eq!(b["lfs"]["stored"], true, "{b}");
    let (s, raw) = owner.get_bytes(&format!("/api/v1/projects/{proj}/repository/raw?ref=main&path=weights.bin")).await;
    assert_eq!(s, 200);
    assert_eq!(raw, data);

    let clone = srv.work_dir("lfs-s3-clone");
    must(git(&clone, &["lfs", "install"]).await);
    must(git(&clone, &["clone", "-q", &srv.http_url("olivia", "acme/platform/api"), "c"]).await);
    assert_eq!(std::fs::read(clone.join("c/weights.bin")).unwrap(), data);
}

/// Project uploads in S3: streamed in, served back, gone with the project.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn uploads_on_s3(pool: sqlx::PgPool) {
    if !available("S3", &env("FORGUST_TEST_S3_ENDPOINT", "http://127.0.0.1:9010")).await {
        return;
    }
    let srv = TestServer::start_with(pool, s3_config).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    let data: Vec<u8> = unique("file-").into_bytes().into_iter().chain((0..3_000_000u32).map(|i| (i % 251) as u8)).collect();
    let (code, up) = owner.upload(&format!("/api/v1/projects/{proj}/uploads"), "build.bin", &data).await;
    assert_eq!(code, 201, "{up}");
    let path = up["full_path"].as_str().unwrap();
    // a download comes straight from S3, presigned, named and not sniffable as a page
    let r = owner.req(reqwest::Method::GET, path).send().await.unwrap();
    assert_eq!(r.status(), 302);
    let location = r.headers()["location"].to_str().unwrap().to_string();
    // the name and type ride in the signature (S3's response-* parameters; the
    // dev server, maxio, ignores them, AWS S3, MinIO and Ceph apply them)
    let u = url::Url::parse(&location).unwrap();
    let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
    assert_eq!(q["response-content-type"], "application/octet-stream");
    assert!(
        q["response-content-disposition"].starts_with("attachment;")
            && q["response-content-disposition"].contains("filename*=UTF-8''build.bin")
    );
    let r = reqwest::get(&location).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.bytes().await.unwrap().as_ref(), &data[..]);
    // still for those who may see the project only
    assert!(matches!(Client::new(&srv.base).get_bytes(path).await.0, 401 | 404));
    let key = format!("uploads/{proj}/{}", path.split('/').nth(5).unwrap());
    assert_eq!(srv.state.blobs.size(&key).await.unwrap(), Some(data.len() as u64));
    owner.delete(&format!("/api/v1/projects/{proj}")).await;
    forgust_server::services::uploads::drain_deletions(&srv.state).await.unwrap();
    assert_eq!(srv.state.blobs.size(&key).await.unwrap(), None);
}

async fn mailpit(path: &str) -> Value {
    let api = env("FORGUST_TEST_MAILPIT_API", "http://127.0.0.1:8026/api/v1");
    reqwest::get(format!("{api}{path}")).await.unwrap().json().await.unwrap()
}

/// Wait for a message to `to` in mailpit; returns its full JSON.
async fn wait_for_mail(to: &str) -> Value {
    for _ in 0..50 {
        let found = mailpit(&format!("/search?query={}", urlencoding(&format!("to:{to}")))).await;
        if let Some(id) = found["messages"].as_array().and_then(|m| m.first()).and_then(|m| m["ID"].as_str()) {
            return mailpit(&format!("/message/{id}")).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("no email to {to} reached mailpit");
}

fn urlencoding(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// A review request goes out through SMTP: the message mailpit receives.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn email_through_smtp(pool: sqlx::PgPool) {
    let api = env("FORGUST_TEST_MAILPIT_API", "http://127.0.0.1:8026/api/v1");
    if !available("mailpit", &format!("{api}/info")).await {
        return;
    }
    let srv = TestServer::start_with(pool, |c| {
        c.email.smtp_url = env("FORGUST_TEST_SMTP_URL", "smtp://127.0.0.1:1026");
        c.email.from = "Forgust <forgust@example.com>".into();
    })
    .await;
    let owner = srv.user("olivia", false).await;
    // a unique reviewer, so parallel runs never read each other's mail
    let reviewer = unique("rev");
    srv.user(&reviewer, false).await;
    let (org, _sub, proj) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": reviewer, "access_level": "developer" })).await;
    let work = srv.work_dir("smtp");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    std::fs::write(work.join("t.txt"), "t\n").unwrap();
    must(git(&work, &["add", "t.txt"]).await);
    must(git(&work, &["commit", "-q", "-m", "t"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&srv.state).await;
    let users = owner.ok_get(&format!("/api/v1/projects/{proj}/users?search={reviewer}")).await;
    let rid = users[0]["id"].as_i64().unwrap();
    owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/merge_requests"),
            json!({ "source_branch": "topic", "title": "Topic", "reviewer_ids": [rid] }),
        )
        .await;
    wait_jobs(&srv.state).await;

    let msg = wait_for_mail(&format!("{reviewer}@example.com")).await;
    assert_eq!(msg["Subject"], "acme/platform/api !1: Topic");
    assert_eq!(msg["From"]["Address"], "forgust@example.com");
    assert!(msg["Text"].as_str().unwrap().contains("olivia asked you to review merge request !1"), "{msg}");
    // one message per person, to them, with their reason and a one-click unsubscribe
    assert_eq!(msg["To"][0]["Address"], format!("{reviewer}@example.com"), "{msg}");
    let id = msg["ID"].as_str().unwrap();
    let headers = mailpit(&format!("/message/{id}/headers")).await;
    assert_eq!(headers["X-Forgust-Notification-Reason"][0], "directly_addressed", "{headers}");
    assert!(headers["List-Unsubscribe"][0].as_str().unwrap().contains("/api/v1/unsubscribe/"), "{headers}");
    assert_eq!(headers["List-Unsubscribe-Post"][0], "List-Unsubscribe=One-Click");
    assert!(headers["References"][0].as_str().unwrap().starts_with("<merge_request-"), "{headers}");
}

// ---- OpenBao

/// OpenBao's API as root, with mounts of this test's own.
struct Bao {
    url: String,
    /// Names its transit, JWT and AppRole mounts, and its KV folder.
    id: String,
    secret_id: tempfile::NamedTempFile,
    role_id: String,
}

impl Bao {
    async fn call(&self, method: &str, path: &str, body: Value) -> Value {
        let r = reqwest::Client::new()
            .request(method.parse().unwrap(), format!("{}/v1/{path}", self.url))
            .header("X-Vault-Token", "root")
            .json(&body)
            .send()
            .await
            .unwrap();
        let (status, text) = (r.status(), r.text().await.unwrap());
        assert!(status.is_success(), "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// As an administrator sets it up: transit keys, a policy and an AppRole for Forgust.
    async fn start() -> Option<Bao> {
        let url = env("FORGUST_TEST_OPENBAO", "http://127.0.0.1:8210");
        if !available("OpenBao", &format!("{url}/v1/sys/health")).await {
            return None;
        }
        let mut bao = Bao { url, id: unique("t"), secret_id: tempfile::NamedTempFile::new().unwrap(), role_id: String::new() };
        let id = bao.id.clone();
        for (at, kind) in [(format!("sys/mounts/transit-{id}"), "transit"), (format!("sys/auth/jwt-{id}"), "jwt")] {
            bao.call("POST", &at, json!({ "type": kind })).await;
        }
        bao.call("POST", &format!("sys/auth/approle-{id}"), json!({ "type": "approle" })).await;
        bao.call("POST", &format!("transit-{id}/keys/forgust"), json!({})).await;
        bao.call("POST", &format!("transit-{id}/keys/forgust-ci"), json!({ "type": "ecdsa-p256" })).await;
        let policy = format!(
            r#"path "transit-{id}/encrypt/forgust" {{ capabilities = ["update"] }}
path "transit-{id}/decrypt/forgust" {{ capabilities = ["update"] }}
path "transit-{id}/keys/forgust-ci" {{ capabilities = ["read"] }}
path "transit-{id}/sign/forgust-ci/*" {{ capabilities = ["update"] }}
path "secret/data/{id}/forgust" {{ capabilities = ["read"] }}"#
        );
        bao.call("POST", &format!("sys/policies/acl/forgust-{id}"), json!({ "policy": policy })).await;
        let role = format!("auth/approle-{id}/role/forgust");
        bao.call("POST", &role, json!({ "token_policies": [format!("forgust-{id}")], "token_ttl": "10m" })).await;
        bao.role_id = bao.call("GET", &format!("{role}/role-id"), json!({})).await["data"]["role_id"].as_str().unwrap().into();
        let secret = bao.call("POST", &format!("{role}/secret-id"), json!({})).await;
        std::fs::write(bao.secret_id.path(), secret["data"]["secret_id"].as_str().unwrap()).unwrap();
        Some(bao)
    }

    fn config(&self, c: &mut Config) {
        c.openbao.address = self.url.clone();
        c.openbao.auth_mount = format!("approle-{}", self.id);
        c.openbao.role_id = self.role_id.clone();
        c.openbao.secret_id_file = self.secret_id.path().into();
        c.openbao.transit_mount = format!("transit-{}", self.id);
        c.openbao.ci_auth_mount = format!("jwt-{}", self.id);
        c.openbao.ci_role = "jobs".into();
    }

    async fn put(&self, path: &str, data: Value) {
        self.call("POST", &format!("secret/data/{}/{path}", self.id), json!({ "data": data })).await;
    }
}

/// Settings that point to OpenBao are read at startup, as Forgust's AppRole.
#[tokio::test]
async fn config_secrets_in_openbao() {
    let Some(bao) = Bao::start().await else { return };
    bao.put("forgust", json!({ "metrics": "scrape-me", "smtp": "smtp://u:p@mail", "blank": "" })).await;
    bao.put("other", json!({ "x": "not for Forgust" })).await;
    let mut cfg = Config::default();
    bao.config(&mut cfg);
    cfg.telemetry.metrics_token = format!("openbao:secret/{}/forgust#metrics", bao.id);
    cfg.email.smtp_url = format!("openbao:secret/{}/forgust#smtp", bao.id);
    let mut got = cfg.clone();
    forgust_server::openbao::resolve(&mut got).await.unwrap();
    assert_eq!((got.telemetry.metrics_token.as_str(), got.email.smtp_url.as_str()), ("scrape-me", "smtp://u:p@mail"));

    // each failure names the setting or the server, and why
    let metrics = |at: &str| {
        let mut c = cfg.clone();
        c.telemetry.metrics_token = format!("openbao:secret/{}/{at}", bao.id);
        c
    };
    let (mut role, mut address) = (cfg.clone(), cfg.clone());
    role.openbao.role_id = "wrong".into();
    address.openbao.address = "http://127.0.0.1:9".into();
    for (mut c, says) in [
        (metrics("forgust#gone"), ["telemetry.metrics_token", "no field `gone`"]),
        (metrics("forgust#blank"), ["telemetry.metrics_token", "is empty"]),
        (metrics("other#x"), ["telemetry.metrics_token", "403"]),
        (role, ["signing in to OpenBao", "400"]),
        (address, ["signing in to OpenBao", "can't be reached"]),
    ] {
        let e = format!("{:#}", forgust_server::openbao::resolve(&mut c).await.unwrap_err());
        assert!(says.iter().all(|s| e.contains(s)), "{says:?}: {e}");
    }
}

/// The secret key moves into OpenBao, then changes, and what is stored stays readable.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn secret_key_in_openbao(pool: sqlx::PgPool) {
    use forgust_server::openbao::OpenBao;
    use forgust_server::services::data_keys;
    let Some(bao) = Bao::start().await else { return };
    let local = forgust_server::crypto::SecretBox::generate_key();
    let stored = || async {
        sqlx::query_scalar::<_, String>("SELECT value_enc FROM ci_variables WHERE key = 'TOKEN'").fetch_one(&pool).await.unwrap()
    };

    // OpenBao is there, the key not in it yet
    let first = TestServer::start_with(pool.clone(), |c| {
        bao.config(c);
        c.security.secret_key = local.clone();
    })
    .await;
    let owner = first.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await["id"].as_i64().unwrap();
    let variables = format!("/api/v1/projects/{p}/variables");
    owner.ok_post(&variables, json!({ "key": "TOKEN", "value": "kept-all-along" })).await;
    let link = first.state.secrets.sign("unsubscribe:1:1");

    let mut cfg = Config::default();
    bao.config(&mut cfg);
    let client = OpenBao::connect(&cfg.openbao).await.unwrap();
    // a key that opens nothing here is not wrapped
    cfg.security.secret_key = forgust_server::crypto::SecretBox::generate_key();
    let e = data_keys::wrap_local(&cfg, &pool, client.as_ref()).await.unwrap_err().to_string();
    assert!(e.contains("does not open"), "{e}");
    cfg.security.secret_key = local.clone();
    assert!(data_keys::rotate(&pool, client.as_ref()).await.is_err(), "nothing to rotate yet");
    data_keys::wrap_local(&cfg, &pool, client.as_ref()).await.unwrap();
    assert!(data_keys::wrap_local(&cfg, &pool, client.as_ref()).await.is_err(), "once");

    // the key is gone from the configuration: only OpenBao gives it
    let srv = TestServer::start_with(pool.clone(), |c| bao.config(c)).await;
    let owner = {
        let mut c = Client::new(&srv.base);
        c.login("alice", &password("alice")).await;
        c
    };
    assert_eq!(owner.ok_get(&variables).await[0]["value"], "kept-all-along");
    let mut without = Config::default();
    without.server.data_dir = srv.work_dir("empty");
    let e = data_keys::load(&without, &pool, None).await.unwrap_err().to_string();
    assert!(e.contains("[openbao]"), "{e}");

    without.security.secret_key = forgust_server::crypto::SecretBox::generate_key();
    let e = format!("{:#}", data_keys::load(&without, &pool, None).await.unwrap_err());
    assert!(e.contains("does not open"), "another key than the wrapped one: {e}");

    // running since before the rotation, without OpenBao
    let mut old = Config::default();
    old.security.secret_key = local.clone();
    old.server.data_dir = srv.work_dir("old");
    let old = forgust_server::app::build_state(old, pool.clone(), None).await.unwrap();

    // a new key: loaded, put in use, then everything re-encrypted
    assert!(!stored().await.contains(':'));
    assert_eq!(data_keys::rotate(&pool, client.as_ref()).await.unwrap(), 2);
    assert!(data_keys::rotate(&pool, client.as_ref()).await.is_err(), "one at a time");
    // that server could not open what a new key seals: it holds it back
    let servers = [&srv.state, &first.state];
    data_keys::tick(&old).await.unwrap();
    for s in servers.iter().cycle().take(4) {
        data_keys::tick(s).await.unwrap();
    }
    assert_eq!((srv.state.secrets.versions(), first.state.secrets.versions()), ((2, 1), (2, 1)));
    // stopped, it no longer counts
    sqlx::query("UPDATE data_key_readers SET seen_at = now() - interval '1 hour' WHERE process = $1")
        .bind(&old.process)
        .execute(&pool)
        .await
        .unwrap();
    for s in servers.iter().cycle().take(6) {
        data_keys::tick(s).await.unwrap();
    }
    assert_eq!((srv.state.secrets.versions(), first.state.secrets.versions()), ((2, 2), (2, 2)));
    eventually("the secrets to be re-encrypted", Duration::from_secs(20), || async { stored().await.starts_with("v2:").then_some(()) })
        .await;
    eventually("the audit event", Duration::from_secs(20), || async {
        srv.audit_events("data_key_rotated")
            .await
            .first()
            .map(|(_, _, d)| assert_eq!((&d["version"], &d["unreadable"]), (&json!(2), &json!(0))))
    })
    .await;
    assert_eq!(owner.ok_get(&variables).await[0]["value"], "kept-all-along");
    assert!(srv.state.secrets.verify("unsubscribe:1:1", &link), "links already sent still work");

    // a job that failed for good is queued again: the next rotation waits for it
    sqlx::query("UPDATE data_keys SET resealed_at = NULL, reseal_queued_at = now() - interval '2 hours' WHERE version = 2")
        .execute(&pool)
        .await
        .unwrap();
    data_keys::tick(&srv.state).await.unwrap();
    eventually("the job to run again", Duration::from_secs(20), || async {
        let done: bool =
            sqlx::query_scalar("SELECT resealed_at IS NOT NULL FROM data_keys WHERE version = 2").fetch_one(&pool).await.unwrap();
        done.then_some(())
    })
    .await;

    // a restart reads both keys
    let again = data_keys::load(
        &{
            let mut c = Config::default();
            bao.config(&mut c);
            c
        },
        &pool,
        client.as_ref(),
    )
    .await
    .unwrap();
    assert_eq!(again.versions(), (2, 2));
    assert_eq!(again.decrypt_str(&stored().await).unwrap(), "kept-all-along");
}

/// A server that can't sign in to OpenBao any more still runs: a rotation waits for it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_server_that_lost_openbao_is_seen(pool: sqlx::PgPool) {
    use forgust_server::services::data_keys;
    let Some(bao) = Bao::start().await else { return };
    let role = json!({ "token_policies": [format!("forgust-{}", bao.id)], "token_ttl": "1s" });
    bao.call("POST", &format!("auth/approle-{}/role/forgust", bao.id), role).await;
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    bao.config(&mut cfg);
    cfg.server.data_dir = dir.path().into();
    let state = forgust_server::app::build_state(cfg, pool.clone(), None).await.unwrap();
    std::fs::write(bao.secret_id.path(), "expired").unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let e = format!("{:#}", data_keys::tick(&state).await.unwrap_err());
    assert!(e.contains("OpenBao"), "{e}");
    let seen: Vec<String> = sqlx::query_scalar("SELECT process FROM data_key_readers").fetch_all(&pool).await.unwrap();
    assert_eq!(seen, std::slice::from_ref(&state.process));
}

/// Every sealed column is re-encrypted by a rotation.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn every_sealed_column_is_known(pool: sqlx::PgPool) {
    let columns: Vec<(String, String)> = sqlx::query_as(
        r"SELECT table_name::text, column_name::text FROM information_schema.columns
          WHERE table_schema = 'public' AND column_name LIKE '%\_enc' ORDER BY 1, 2",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let known: Vec<(String, String)> = forgust_db::data_keys::SEALED.iter().map(|(t, c)| (t.to_string(), c.to_string())).collect();
    assert_eq!(columns, known);
}

/// Jobs read their secrets as themselves: OpenBao's role decides, by the claims
/// of an ID token its transit engine signed.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn job_secrets_from_openbao(pool: sqlx::PgPool) {
    use common::scripted_runner::ScriptedRunner;
    let Some(bao) = Bao::start().await else { return };
    let id = bao.id.clone();
    let srv = TestServer::start_with(pool, |c| bao.config(c)).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;

    // OpenBao trusts the key Forgust publishes
    let key = bao.call("GET", &format!("transit-{id}/keys/forgust-ci"), json!({})).await;
    let pem = &key["data"]["keys"]["1"]["public_key"];
    bao.call("POST", &format!("auth/jwt-{id}/config"), json!({ "jwt_validation_pubkeys": [pem], "bound_issuer": srv.base })).await;
    let policy = format!(r#"path "secret/data/{id}/app" {{ capabilities = ["read"] }}"#);
    bao.call("POST", &format!("sys/policies/acl/jobs-{id}"), json!({ "policy": policy })).await;
    let role = json!({
        "role_type": "jwt", "user_claim": "project_path", "bound_audiences": ["openbao"], "token_ttl": "1m",
        "bound_claims": { "project_path": "alice/app", "ref_protected": "true" }, "token_policies": [format!("jobs-{id}")],
    });
    bao.call("POST", &format!("auth/jwt-{id}/role/jobs"), role).await;
    bao.put("app", json!({ "password": "from-the-vault", "region": "eu-west" })).await;
    bao.put("private", json!({ "x": "y" })).await;

    // a variable that is a reference: shown, always masked
    let variables = format!("/api/v1/projects/{project}/variables");
    let reference = format!("secret/{id}/app#region");
    owner.ok_post(&variables, json!({ "key": "REGION", "value": reference, "source": "openbao" })).await;
    let v = &owner.ok_get(&variables).await[0];
    assert_eq!((&v["value"], &v["source"], &v["masked"]), (&json!(reference), &json!("openbao"), &json!(true)), "{v}");
    let (status, _) = owner.post(&variables, json!({ "key": "BAD", "value": "no-field", "source": "openbao" })).await;
    assert_eq!(status, 400);

    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = |path: &str, field: &str| {
        format!(
            "on: push\ndefaults: {{ image: alpine }}\njobs:\n  deploy:\n    secrets: {{ DB_PASSWORD: {{ path: secret/{id}/{path}, field: {field} }} }}\n    steps: [{{ run: ./deploy }}]\n"
        )
    };
    push_files(&srv, &work, "alice", "alice/app", "main", &[(".forgust/workflows/ci.yml", &ci("app", "password"))], "ci").await;
    let job = runner.next().await;
    assert_eq!((job.value("DB_PASSWORD"), job.value("REGION")), (Some("from-the-vault"), Some("eu-west")));
    assert!(job.masked("DB_PASSWORD") && job.masked("REGION"));
    job.complete(&srv, &[], Outcome::Success).await;

    // refused by the policy, then by the role (a branch that isn't protected):
    // the job fails and its log says why
    let failed = |nth: usize| {
        let (owner, pool) = (&owner, &srv.state.db);
        async move {
            eventually("the job to fail", Duration::from_secs(20), || async {
                let ids: Vec<(i64, String)> = sqlx::query_as("SELECT id, status FROM ci_builds ORDER BY id").fetch_all(pool).await.unwrap();
                let (job, status) = ids.get(nth)?;
                if status != "failed" {
                    return None;
                }
                let (_, log) = owner.get_bytes(&format!("/api/v1/projects/{project}/jobs/{job}/trace")).await;
                Some(String::from_utf8_lossy(&log).into_owned())
            })
            .await
        }
    };
    push_files(&srv, &work, "alice", "alice/app", "main", &[(".forgust/workflows/ci.yml", &ci("private", "x"))], "ci").await;
    let log = failed(1).await;
    assert!(log.contains("DB_PASSWORD") && log.contains("403"), "{log}");
    push_files(&srv, &work, "alice", "alice/app", "topic", &[(".forgust/workflows/ci.yml", &ci("app", "password"))], "ci").await;
    let log = failed(2).await;
    assert!(log.contains("ref_protected"), "{log}");
    assert!(!log.contains("from-the-vault"));

    // the key is published, and signs what `id-tokens:` ask for
    let keys: Value = reqwest::get(format!("{}/oauth/discovery/keys", srv.base)).await.unwrap().json().await.unwrap();
    assert_eq!(keys["keys"].as_array().unwrap().len(), 1, "{keys}");
}
