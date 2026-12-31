//! Against real backing services (compose.dev.yml): S3 for the blob store
//! (maxio), SMTP for email (mailpit) and the secret storage (OpenBao). Each test
//! skips when its service is not reachable, except in CI (`CI` set), where that is a failure.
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
use common::openbao::{Bao, available, env, unique};
use common::*;
use forgust_server::blob::{BlobStore, ObjectStoreBlobs};
use forgust_server::config::Config;
use futures::StreamExt;
use serde_json::{Value, json};

fn s3_config(c: &mut Config) {
    c.blobs.backend = "s3".into();
    c.blobs.s3_endpoint = env("FORGUST_TEST_S3_ENDPOINT", "http://127.0.0.1:9010");
    c.blobs.s3_bucket = env("FORGUST_TEST_S3_BUCKET", "forgust");
    c.blobs.s3_access_key_id = env("FORGUST_TEST_S3_ACCESS_KEY", "forgust");
    c.blobs.s3_secret_access_key = env("FORGUST_TEST_S3_SECRET_KEY", "forgust-secret");
    c.blobs.s3_allow_http = true;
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

/// A project's package in S3: read there for what it says of itself, downloaded from there.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn packages_on_s3(pool: sqlx::PgPool) {
    if !available("S3", &env("FORGUST_TEST_S3_ENDPOINT", "http://127.0.0.1:9010")).await {
        return;
    }
    let srv = TestServer::start_with(pool, s3_config).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let metadata = "Metadata-Version: 2.1\nName: tool\nVersion: 1.0\n";
    let files = [("tool.py", "x = 1\n"), ("tool-1.0.dist-info/METADATA", metadata), ("tool-1.0.dist-info/WHEEL", "Wheel-Version: 1.0\n")];
    let data = zip_of(&srv.work_dir("wheel"), &files).await;
    let name = "tool-1.0-py3-none-any.whl";
    let form = reqwest::multipart::Form::new()
        .text(":action", "file_upload")
        .part("content", reqwest::multipart::Part::bytes(data.clone()).file_name(name));
    let pw = password("olivia");
    let sent = reqwest::Client::new().post(format!("{}/api/v4/projects/{p}/packages/pypi", srv.base)).basic_auth("olivia", Some(&pw));
    let r = sent.multipart(form).send().await.unwrap();
    assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());

    let k = owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await[0].clone();
    let at = format!("/api/v1/projects/{p}/packages/{}", k["id"]);
    let f = owner.ok_get(&format!("{at}/versions/1.0")).await["files"][0].clone();
    let sha256 = f["sha256"].as_str().unwrap();
    for path in [format!("{at}/files/{}", f["id"]), format!("/api/v4/projects/{p}/packages/pypi/files/{sha256}/{name}")] {
        let r = owner.req(reqwest::Method::GET, &path).basic_auth("olivia", Some(&pw)).send().await.unwrap();
        assert_eq!(r.status(), 302, "{path}");
        let link = r.headers()["location"].to_str().unwrap();
        assert!(link.contains("response-content-disposition") && link.contains(name), "{link}");
        assert_eq!(reqwest::get(link).await.unwrap().bytes().await.unwrap(), data);
    }
    assert_eq!(owner.delete(&at).await.0, 200);
    forgust_server::services::uploads::drain_deletions(&srv.state).await.unwrap();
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

// ---- the secret storage

/// Settings that point to the secret storage are read at startup, as Forgust's AppRole.
#[tokio::test]
async fn config_secrets_in_secret_storage() {
    let Some(bao) = Bao::start().await else { return };
    bao.put("forgust", json!({ "metrics": "scrape-me", "smtp": "smtp://u:p@mail", "blank": "" })).await;
    bao.put("other", json!({ "x": "not for Forgust" })).await;
    let mut cfg = Config::default();
    bao.config(&mut cfg);
    cfg.telemetry.metrics_token = format!("secretref:secret/{}/forgust#metrics", bao.id);
    cfg.email.smtp_url = format!("secretref:secret/{}/forgust#smtp", bao.id);
    let mut got = cfg.clone();
    forgust_server::secret_storage::resolve(&mut got).await.unwrap();
    assert_eq!((got.telemetry.metrics_token.as_str(), got.email.smtp_url.as_str()), ("scrape-me", "smtp://u:p@mail"));

    // each failure names the setting or the server, and why
    let metrics = |at: &str| {
        let mut c = cfg.clone();
        c.telemetry.metrics_token = format!("secretref:secret/{}/{at}", bao.id);
        c
    };
    let (mut role, mut address) = (cfg.clone(), cfg.clone());
    role.secret_storage.role_id = "wrong".into();
    address.secret_storage.address = "http://127.0.0.1:9".into();
    for (mut c, says) in [
        (metrics("forgust#gone"), ["telemetry.metrics_token", "no field `gone`"]),
        (metrics("forgust#blank"), ["telemetry.metrics_token", "is empty"]),
        (metrics("other#x"), ["telemetry.metrics_token", "403"]),
        (role, ["signing in to the secret storage", "400"]),
        (address, ["signing in to the secret storage", "can't be reached"]),
    ] {
        let e = format!("{:#}", forgust_server::secret_storage::resolve(&mut c).await.unwrap_err());
        assert!(says.iter().all(|s| e.contains(s)), "{says:?}: {e}");
    }
}

/// The secret key moves into the secret storage, then changes, and what is stored stays readable.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn secret_key_in_secret_storage(pool: sqlx::PgPool) {
    use forgust_server::secret_storage::SecretStorage;
    use forgust_server::services::data_keys;
    let Some(bao) = Bao::start().await else { return };
    let local = forgust_server::crypto::SecretBox::generate_key();
    let stored = || async {
        sqlx::query_scalar::<_, String>("SELECT value_enc FROM ci_variables WHERE key = 'TOKEN'").fetch_one(&pool).await.unwrap()
    };

    // the secret storage is there, the key not in it yet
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
    let client = SecretStorage::connect(&cfg.secret_storage).await.unwrap();
    // a key that opens nothing here is not wrapped
    cfg.security.secret_key = forgust_server::crypto::SecretBox::generate_key();
    let e = data_keys::wrap_local(&cfg, &pool, client.as_ref()).await.unwrap_err().to_string();
    assert!(e.contains("does not open"), "{e}");
    cfg.security.secret_key = local.clone();
    assert!(data_keys::rotate(&pool, client.as_ref()).await.is_err(), "nothing to rotate yet");
    data_keys::wrap_local(&cfg, &pool, client.as_ref()).await.unwrap();
    assert!(data_keys::wrap_local(&cfg, &pool, client.as_ref()).await.is_err(), "once");

    // the key is gone from the configuration: only the secret storage gives it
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
    assert!(e.contains("[secret_storage]"), "{e}");

    without.security.secret_key = forgust_server::crypto::SecretBox::generate_key();
    let e = format!("{:#}", data_keys::load(&without, &pool, None).await.unwrap_err());
    assert!(e.contains("does not open"), "another key than the wrapped one: {e}");

    // running since before the rotation, without the secret storage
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

/// The secret storage can be left: the key comes back, after a change of key too, and what refers to it is listed.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn secret_storage_can_be_left(pool: sqlx::PgPool) {
    use forgust_server::secret_storage::SecretStorage;
    use forgust_server::services::data_keys;
    let Some(bao) = Bao::start().await else { return };
    // made with the secret storage: there never was a local key
    let srv = TestServer::start_with(pool.clone(), |c| {
        bao.config(c);
        c.secret_storage.ci_role = "jobs".into();
    })
    .await;
    let owner = srv.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app", "path": "app" })).await["id"].as_i64().unwrap();
    let variables = format!("/api/v1/projects/{p}/variables");
    owner.ok_post(&variables, json!({ "key": "TOKEN", "value": "kept-all-along" })).await;
    owner.ok_post(&variables, json!({ "key": "FAR", "value": "secret/x#y", "source": "reference" })).await;
    let options = srv.state.secrets.encrypt_json(&json!({ "K": "secretref:secret/ai#k" })).unwrap();
    let set = "INSERT INTO ai_review_instance (secret_options_enc) VALUES ($1) ON CONFLICT (id) DO UPDATE SET secret_options_enc = $1";
    sqlx::query(set).bind(&options).execute(&pool).await.unwrap();
    let token = || async {
        sqlx::query_scalar::<_, String>("SELECT value_enc FROM ci_variables WHERE key = 'TOKEN'").fetch_one(&pool).await.unwrap()
    };
    let stopped = || async { sqlx::query("UPDATE data_key_readers SET seen_at = now() - interval '1 hour'").execute(&pool).await.unwrap() };

    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    bao.config(&mut cfg);
    cfg.server.data_dir = dir.path().into();
    let file = dir.path().join("secret.key");
    let client = SecretStorage::connect(&cfg.secret_storage).await.unwrap();
    let mut without = Config::default();
    without.server.data_dir = dir.path().into();

    // not while a server runs
    data_keys::tick(&srv.state).await.unwrap();
    let e = data_keys::unwrap_to_local(&cfg, &pool, client.as_ref()).await.err().unwrap().to_string();
    assert!(e.contains("is running") && !file.exists(), "{e}");
    // nor over another key
    stopped().await;
    std::fs::write(&file, forgust_server::crypto::SecretBox::generate_key()).unwrap();
    let e = data_keys::unwrap_to_local(&cfg, &pool, client.as_ref()).await.err().unwrap().to_string();
    assert!(e.contains("another key"), "{e}");
    std::fs::remove_file(&file).unwrap();

    let done = data_keys::unwrap_to_local(&cfg, &pool, client.as_ref()).await.unwrap();
    assert_eq!((done.key.as_str(), done.unreadable, done.rotated), (file.to_str().unwrap(), 0, false));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let secrets = data_keys::load(&without, &pool, None).await.unwrap();
    assert_eq!(secrets.decrypt_str(&token().await).unwrap(), "kept-all-along");
    let left = data_keys::references(&pool, &secrets).await.unwrap();
    assert_eq!(left, ["Admin area: AI review's secret options", "alice/app: CI/CD variable FAR"]);
    assert!(data_keys::unwrap_to_local(&cfg, &pool, client.as_ref()).await.is_err(), "once");

    // wrapped again and changed, but not everything re-encrypted yet
    data_keys::wrap_local(&cfg, &pool, client.as_ref()).await.unwrap();
    std::fs::remove_file(&file).unwrap();
    data_keys::rotate(&pool, client.as_ref()).await.unwrap();
    sqlx::query("UPDATE data_keys SET activated_at = now()").execute(&pool).await.unwrap();
    let both = data_keys::load(&cfg, &pool, client.as_ref()).await.unwrap();
    assert_eq!(both.versions(), (2, 2));
    let far = both.encrypt(b"secret/new#y").unwrap();
    sqlx::query("UPDATE ci_variables SET value_enc = $1 WHERE key = 'FAR'").bind(&far).execute(&pool).await.unwrap();
    assert!(far.starts_with("v2:") && !token().await.contains(':'));
    stopped().await;
    let done = data_keys::unwrap_to_local(&cfg, &pool, client.as_ref()).await.unwrap();
    assert_eq!((done.unreadable, done.rotated), (0, true));
    let secrets = data_keys::load(&without, &pool, None).await.unwrap();
    assert_eq!((secrets.versions(), secrets.decrypt_str(&token().await).unwrap().as_str()), ((1, 1), "kept-all-along"));
    let far: String = sqlx::query_scalar("SELECT value_enc FROM ci_variables WHERE key = 'FAR'").fetch_one(&pool).await.unwrap();
    assert_eq!(secrets.decrypt_str(&far).unwrap(), "secret/new#y");
    assert_eq!(data_keys::references(&pool, &secrets).await.unwrap().len(), 2);

    // and a server starts without it
    let plain = TestServer::start_with(pool.clone(), |c| c.server.data_dir = dir.path().into()).await;
    let mut c = Client::new(&plain.base);
    c.login("alice", &password("alice")).await;
    let all = c.ok_get(&variables).await;
    assert!(all.as_array().unwrap().iter().any(|v| v["value"] == "kept-all-along"), "{all}");
}

/// A server that can't sign in to the secret storage any more still runs: a rotation waits for it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_server_that_lost_secret_storage_is_seen(pool: sqlx::PgPool) {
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
    assert!(e.contains("the secret storage"), "{e}");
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

/// Jobs read their secrets as themselves: the secret storage's role decides, by the claims
/// of an ID token its transit engine signed.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn job_secrets_from_secret_storage(pool: sqlx::PgPool) {
    use common::scripted_runner::ScriptedRunner;
    let Some(bao) = Bao::start().await else { return };
    let id = bao.id.clone();
    let srv = TestServer::start_with(pool, |c| bao.config(c)).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;

    bao.trust(&srv, json!({ "project_path": "alice/app", "ref_protected": "true" })).await;
    bao.put("app", json!({ "password": "from-the-vault", "region": "eu-west" })).await;
    bao.put("private", json!({ "x": "y" })).await;

    // a variable that is a reference: shown, always masked
    let variables = format!("/api/v1/projects/{project}/variables");
    let reference = format!("secret/{id}/app#region");
    owner.ok_post(&variables, json!({ "key": "REGION", "value": reference, "source": "reference" })).await;
    let v = &owner.ok_get(&variables).await[0];
    assert_eq!((&v["value"], &v["source"], &v["masked"]), (&json!(reference), &json!("reference"), &json!(true)), "{v}");
    let (status, _) = owner.post(&variables, json!({ "key": "BAD", "value": "no-field", "source": "reference" })).await;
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

/// The SSH server shows the host key the secret storage holds, and makes none of its own.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn ssh_host_key_in_secret_storage(pool: sqlx::PgPool) {
    use forgust_server::ssh::load_or_create_host_key;
    use russh::keys::Algorithm;
    let Some(bao) = Bao::start().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let (host, mine) = (dir.path().join("host"), dir.path().join("mine"));
    let host_key = load_or_create_host_key(&host, Algorithm::Ed25519).unwrap().public_key().to_openssh().unwrap();
    let my_key = load_or_create_host_key(&mine, Algorithm::Ed25519).unwrap().public_key().to_openssh().unwrap();
    bao.put("forgust", json!({ "ssh": std::fs::read_to_string(&host).unwrap() })).await;
    let mut cfg = Config::default();
    bao.config(&mut cfg);
    cfg.server.ssh_host_key = format!("secretref:secret/{}/forgust#ssh", bao.id);
    forgust_server::secret_storage::resolve(&mut cfg).await.unwrap();

    let srv = TestServer::start_with(pool, |c| c.server.ssh_host_key = cfg.server.ssh_host_key).await;
    let owner = srv.user("alice", false).await;
    owner.ok_post("/api/v1/user/keys", json!({ "title": "laptop", "key": my_key })).await;
    owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    // a client that knows that key only, and refuses any other
    let known = dir.path().join("known_hosts");
    std::fs::write(&known, format!("[127.0.0.1]:{} {host_key}\n", srv.ssh_port)).unwrap();
    let ssh =
        format!("ssh -i {} -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile={}", mine.display(), known.display());
    let url = format!("ssh://git@127.0.0.1:{}/alice/app.git", srv.ssh_port);
    must(git_env(dir.path(), &["ls-remote", &url], &[("GIT_SSH_COMMAND", ssh.as_str())]).await);
    for file in ["ssh_host_ed25519_key", "ssh_host_mldsa44_ed25519_key"] {
        assert!(!srv.state.cfg.server.data_dir.join(file).exists(), "{file}");
    }
}

/// When the secret storage starts signing ID tokens, the key that did before stays
/// published for as long as its tokens can live, and signs again without it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_previous_id_token_key_stays_published(pool: sqlx::PgPool) {
    let Some(bao) = Bao::start().await else { return };
    let published = |srv: &TestServer| {
        let url = format!("{}/oauth/discovery/keys", srv.base);
        async move {
            let v: Value = reqwest::get(url).await.unwrap().json().await.unwrap();
            v["keys"].as_array().unwrap().clone()
        }
    };
    let local = forgust_server::crypto::SecretBox::generate_key();
    let own = {
        let srv = TestServer::start_with(pool.clone(), |c| c.security.secret_key = local.clone()).await;
        published(&srv).await
    };
    assert_eq!(own.len(), 1);

    let srv = TestServer::start_with(pool.clone(), |c| {
        bao.config(c);
        c.security.secret_key = local.clone();
    })
    .await;
    let both = published(&srv).await;
    assert_eq!(both.len(), 2, "{both:?}");
    assert_ne!(both[0]["kid"], own[0]["kid"], "the secret storage's comes first");
    assert_eq!(both[1], own[0], "the same key: tokens it signed still verify");
    for (ago, left) in [("23 hours", 2), ("25 hours", 1)] {
        sqlx::query("UPDATE instance_keys SET retired_at = now() - $1::interval").bind(ago).execute(&pool).await.unwrap();
        assert_eq!(published(&srv).await.len(), left, "retired {ago} ago");
    }

    let srv = TestServer::start_with(pool.clone(), |c| c.security.secret_key = local.clone()).await;
    assert_eq!(published(&srv).await, own, "the secret storage no longer signs");
}

/// `DOCKER_AUTH_CONFIG` in the secret storage can't be read before there is a job: a
/// function that can't be pinned says so.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn functions_are_pinned_without_registry_credentials_in_secret_storage(pool: sqlx::PgPool) {
    let Some(bao) = Bao::start().await else { return };
    let srv = TestServer::start_with(pool, |c| bao.config(c)).await;
    let owner = srv.user("alice", false).await;
    let (project, _, _) = project_runner(&owner, "forgust").await;
    let variables = format!("/api/v1/projects/{project}/variables");
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  x:\n    steps: [{ uses: \"127.0.0.1:9/x/f:1\" }]\n";
    let mut errors = Vec::new();
    for body in [
        json!({ "key": "DOCKER_AUTH_CONFIG", "value": format!("secret/{}/app#auth", bao.id), "source": "reference" }),
        json!({ "key": "DOCKER_AUTH_CONFIG", "value": "{}", "source": "value", "masked": false }),
    ] {
        owner.ok_post(&variables, body).await;
        let ci = format!("{ci}# {}\n", errors.len());
        push_files(&srv, &work, "alice", "alice/app", "main", &[(".forgust/workflows/ci.yml", &ci)], "ci").await;
        let e: String =
            sqlx::query_scalar("SELECT yaml_errors FROM ci_pipelines ORDER BY id DESC LIMIT 1").fetch_one(&srv.state.db).await.unwrap();
        assert!(e.contains("can't be pinned"), "{e}");
        errors.push(e);
    }
    assert!(errors[0].contains("DOCKER_AUTH_CONFIG") && errors[0].contains("the secret storage"), "{}", errors[0]);
    assert!(!errors[1].contains("the secret storage"), "{}", errors[1]);
}

/// While the secret storage doesn't answer, jobs that need it fail one after the other,
/// and the server still listens to the runner they were for.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_stuck_secret_storage_leaves_runners_connected(pool: sqlx::PgPool) {
    use common::scripted_runner::ScriptedRunner;
    // Forgust signs in, jobs wait
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new()
        .route("/v1/auth/token/lookup-self", axum::routing::get(|| async { axum::Json(json!({})) }))
        .fallback(std::future::pending::<()>);
    tokio::spawn(async move { axum::serve(listener, app).await });
    let srv = TestServer::start_with(pool.clone(), |c| {
        c.secret_storage.address = address;
        c.secret_storage.auth = "token".into();
        c.secret_storage.token = "root".into();
        c.secret_storage.transit_key = String::new();
        c.secret_storage.ci_signing_key = String::new();
        c.secret_storage.ci_role = "jobs".into();
        c.secret_storage.timeout_secs = 2;
        // a runner silent for three seconds is disconnected
        c.ci.runner_heartbeat_secs = 1;
    })
    .await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let connected = || async {
        let at = "SELECT connected_at FROM ci_runner_machines WHERE runner_id = $1";
        sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(at).bind(runner_id).fetch_one(&pool).await.unwrap()
    };
    let since = Some(eventually("the runner's connection", Duration::from_secs(5), connected).await);
    let mut ci = "on: push\ndefaults: { image: alpine }\njobs:\n  first:\n    steps: [{ run: 'true' }]\n".to_string();
    for n in 1..=6 {
        ci += &format!("  s{n}:\n    secrets: {{ X: {{ path: secret/app, field: x }} }}\n    steps: [{{ run: 'true' }}]\n");
    }
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    push_files(&srv, &work, "alice", "alice/app", "main", &[(".forgust/workflows/ci.yml", &ci)], "ci").await;
    let job = runner.next().await;
    job.line("said meanwhile");
    let count = |status: &'static str| {
        let pool = &pool;
        async move {
            let n = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ci_builds WHERE status = $1").bind(status);
            n.fetch_one(pool).await.unwrap()
        }
    };
    eventually("the log of the running job", Duration::from_secs(20), || async {
        let (_, log) = owner.get_bytes(&format!("/api/v1/projects/{project}/jobs/{}/trace", job.job.id)).await;
        String::from_utf8_lossy(&log).contains("said meanwhile").then_some(())
    })
    .await;
    assert!(count("failed").await < 6, "its log waited for every other job");
    eventually("the others to fail", Duration::from_secs(40), || async { (count("failed").await == 6).then_some(()) }).await;
    job.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(connected().await, since, "the runner was disconnected");
}

/// The commits Forgust makes are signed by a key that stays in the secret storage: git
/// agrees, they show as verified, and nobody else can claim the key. Without a signature there is no commit.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn commits_signed_by_secret_storage(pool: sqlx::PgPool) {
    use base64::Engine;
    let Some(bao) = Bao::start().await else { return };
    let id = bao.id.clone();
    let srv = TestServer::start_with(pool, |c| {
        bao.config(c);
        c.secret_storage.commit_signing_key = "forgust-commits".into();
    })
    .await;
    let owner = srv.user("alice", false).await;
    let project = owner.ok_post("/api/v1/projects", json!({ "name": "app", "path": "app" })).await["id"].as_i64().unwrap();
    let base = format!("/api/v1/projects/{project}");
    let public = |version: &'static str| {
        let (bao, id) = (&bao, &id);
        async move {
            let key = bao.call("GET", &format!("transit-{id}/keys/forgust-commits"), json!({})).await;
            let raw = key["data"]["keys"][version]["public_key"].as_str().unwrap().to_string();
            let raw = base64::engine::general_purpose::STANDARD.decode(raw).unwrap();
            let blob = [&[0, 0, 0, 11][..], b"ssh-ed25519", &[0, 0, 0, 32], &raw].concat();
            format!("ssh-ed25519 {}", base64::engine::general_purpose::STANDARD.encode(blob))
        }
    };
    // on someone's profile, Forgust's key makes them the author of nothing
    let key = public("1").await;
    owner.post("/api/v1/user/keys", json!({ "title": "x", "key": key, "usage_type": "auth_and_signing" })).await;

    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    push_files(&srv, &work, "alice", "alice/app", "main", &[("a.txt", "a\n")], "one").await;
    push_files(&srv, &work, "alice", "alice/app", "topic", &[("b.txt", "b\n")], "two\n\nbody").await;
    let edit = |path: &str| {
        json!({ "branch": "main", "commit_message": format!("edit {path}"),
                "actions": [{ "action": "create", "file_path": path, "content": "x\n" }] })
    };
    owner.ok_post(&format!("{base}/repository/commits"), edit("c.txt")).await;
    // a squash is Forgust's
    owner.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "topic", "title": "Topic" })).await;
    let mr = format!("{base}/merge_requests/1");
    let head = owner.ok_get(&format!("{mr}/merge_status")).await["head_sha"].clone();
    owner.ok_post(&format!("{mr}/merge"), json!({ "method": "squash", "sha": head, "message": "two\n\nbody" })).await;

    let url = srv.http_url("alice", "alice/app");
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    let signers = work.join("../signers");
    std::fs::write(&signers, format!("* {key}\n")).unwrap();
    let allowed = format!("gpg.ssh.allowedSignersFile={}", signers.display());
    let shas = must(git(&work, &["rev-list", "-n", "2", "FETCH_HEAD"]).await);
    let shas: Vec<String> = shas.split_whitespace().map(str::to_string).collect();
    assert_eq!(must(git(&work, &["log", "-1", "--format=%B", "FETCH_HEAD"]).await).trim(), "two\n\nbody");
    for sha in &shas {
        must(git(&work, &["-c", &allowed, "verify-commit", sha]).await);
        let v = owner.ok_get(&format!("{base}/repository/commits/{sha}/signature")).await;
        assert_eq!((&v["verification_status"], &v["by_forgust"], &v["signer"]), (&json!("verified"), &json!(true), &Value::Null), "{v}");
    }

    // a rebase signs nothing: the commit names an author nobody checked
    must(git(&work, &["checkout", "-q", "-B", "forged", "FETCH_HEAD~1"]).await);
    std::fs::write(work.join("e.txt"), "e\n").unwrap();
    must(git(&work, &["add", "-A"]).await);
    must(git(&work, &["commit", "-q", "--author=Root <root@example.com>", "-m", "forged"]).await);
    must(git(&work, &["push", "-q", &url, "forged"]).await);
    owner.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "forged", "title": "Forged" })).await;
    let mr = format!("{base}/merge_requests/2");
    let head = owner.ok_get(&format!("{mr}/merge_status")).await["head_sha"].clone();
    owner.ok_post(&format!("{mr}/merge"), json!({ "method": "rebase", "sha": head })).await;
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    let rebased = must(git(&work, &["rev-parse", "FETCH_HEAD"]).await).trim().to_string();
    assert_ne!(json!(rebased), head);
    assert_eq!(must(git(&work, &["log", "-1", "--format=%ae", "FETCH_HEAD"]).await).trim(), "root@example.com");
    assert_eq!(owner.get(&format!("{base}/repository/commits/{rebased}/signature")).await.0, 404, "a forged author shown as verified");

    // the secret storage can't sign: no commit, and why
    let policy = format!(r#"path "transit-{id}/keys/*" {{ capabilities = ["read"] }}"#);
    bao.call("POST", &format!("sys/policies/acl/forgust-{id}"), json!({ "policy": policy })).await;
    let (status, why) = owner.post(&format!("{base}/repository/commits"), edit("d.txt")).await;
    assert_eq!(status, 503, "{why}");
    assert!(why.to_string().contains("could not be signed"), "{why}");
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    assert_eq!(must(git(&work, &["rev-parse", "FETCH_HEAD"]).await).trim(), rebased);
}

/// A database account made for a job works while it runs, is renewed, and is
/// gone once the job ended.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn temporary_credentials_end_with_the_job(pool: sqlx::PgPool) {
    use common::scripted_runner::ScriptedRunner;
    let Some(bao) = Bao::start().await else { return };
    let id = bao.id.clone();
    let srv = TestServer::start_with(pool, |c| bao.config(c)).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    bao.trust(&srv, json!({ "project_path": "alice/app" })).await;
    bao.database().await;

    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = format!(
        "on: push\ndefaults: {{ image: alpine }}\njobs:\n  t:\n    secrets:\n      DB_USER: {{ path: database-{id}/creds/app, field: username }}\n      DB_PASSWORD: {{ path: database-{id}/creds/app, field: password }}\n    steps: [{{ run: ./t }}]\n"
    );
    push_files(&srv, &work, "alice", "alice/app", "main", &[(".forgust/workflows/ci.yml", &ci)], "ci").await;
    let job = runner.next().await;
    let user = job.value("DB_USER").unwrap().to_string();
    assert!(job.masked("DB_USER") && job.masked("DB_PASSWORD"));
    let db = &srv.state.db;
    // of one reading: the password is that user's
    let mut at = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    at.set_username(&user).unwrap();
    at.set_password(Some(job.value("DB_PASSWORD").unwrap())).unwrap();
    use sqlx::Connection;
    sqlx::PgConnection::connect(at.as_str()).await.unwrap().close().await.unwrap();

    // renewed when due; the token lives a minute, the account ten
    let ends = "SELECT extract(epoch FROM ends_at - now())::float8 FROM ci_job_leases";
    sqlx::query("UPDATE ci_job_leases SET renew_at = now(), ends_at = now() + interval '5 seconds'").execute(db).await.unwrap();
    forgust_server::ci::leases::sweep(&srv.state).await.unwrap();
    let left: f64 = sqlx::query_scalar(ends).fetch_one(db).await.unwrap();
    assert!((50.0..=60.0).contains(&left), "{left}");

    // one that can't be renewed any more is given up alone
    sqlx::query("UPDATE ci_job_leases SET leases = array_append(leases, 'gone/creds/x/1'), renew_at = now(), ends_at = now() + interval '5 seconds'")
        .execute(db)
        .await
        .unwrap();
    forgust_server::ci::leases::sweep(&srv.state).await.unwrap();
    let left: f64 = sqlx::query_scalar(ends).fetch_one(db).await.unwrap();
    assert!((50.0..=60.0).contains(&left), "{left}");
    let kept: Vec<String> = sqlx::query_scalar("SELECT unnest(leases) FROM ci_job_leases").fetch_all(db).await.unwrap();
    assert!(kept.len() == 1 && kept[0].starts_with(&format!("database-{id}/")), "{kept:?}");

    let exists = || async {
        sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)").bind(&user).fetch_one(db).await.unwrap()
    };
    assert!(exists().await);
    let admin = srv.user("root", true).await;
    assert_eq!(admin.ok_get("/api/v1/admin/secret_storage").await["jobs_holding"], 1);
    job.complete(&srv, &[], common::scripted_runner::Outcome::Success).await;
    eventually("the account to be gone", Duration::from_secs(20), || async { (!exists().await).then_some(()) }).await;
    eventually("the session to be forgotten", Duration::from_secs(20), || async {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM ci_job_leases").fetch_one(db).await.unwrap();
        (n == 0).then_some(())
    })
    .await;
}

/// The admin area says what the secret storage is used for and whether it answers, and no secret.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn secret_storage_in_the_admin_area(pool: sqlx::PgPool) {
    let Some(bao) = Bao::start().await else { return };
    let srv = TestServer::start_with(pool, |c| bao.config(c)).await;
    let (admin, other) = (srv.user("root", true).await, srv.user("alice", false).await);
    let at = "/api/v1/admin/secret_storage";
    assert!([403, 404].contains(&other.get(at).await.0));

    let of = |s: &Value, kind: &str| s["uses"].as_array().unwrap().iter().find(|u| u["kind"] == kind).unwrap().clone();
    let s = admin.ok_get(at).await;
    assert_eq!(s["connection"]["error"], Value::Null, "{s}");
    assert_eq!(s["root_key"]["version"], 1);
    assert_eq!((&s["root_key"]["loading"], &s["root_key"]["resealing"]), (&json!(false), &json!(false)));
    for kind in ["root_key", "id_tokens"] {
        let u = of(&s, kind);
        assert!(u["on"] == true && u["error"].is_null(), "{u}");
    }
    assert_eq!(of(&s, "admin_tokens")["on"], false);
    let secret_id = std::fs::read_to_string(bao.secret_id.path()).unwrap();
    let wrapped: String = sqlx::query_scalar("SELECT wrapped FROM data_keys").fetch_one(&srv.state.db).await.unwrap();
    for hidden in [secret_id.trim(), wrapped.as_str(), srv.state.secret_storage.as_ref().unwrap().config().role_id.as_str()] {
        assert!(!s.to_string().contains(hidden));
    }

    let health = || async {
        let h = admin.ok_get("/api/v1/admin/health").await;
        h["checks"].as_array().unwrap().iter().find(|c| c["name"] == "Secret storage").unwrap().clone()
    };
    assert_eq!(health().await["status"], "ok");

    // a key it may no longer use: that use alone fails
    bao.call("PUT", &format!("sys/policies/acl/forgust-{}", bao.id), json!({ "policy": "path \"none\" { capabilities = [\"read\"] }" }))
        .await;
    let s = admin.ok_get(at).await;
    assert_eq!(s["connection"]["error"], Value::Null, "{s}");
    assert!(of(&s, "root_key")["error"].as_str().unwrap().contains("403"), "{s}");
    assert!(of(&s, "id_tokens")["error"].as_str().unwrap().contains("403"), "{s}");
    let h = health().await;
    assert!(h["status"] == "fail" && h["detail"].as_str().unwrap().contains("root key"), "{h}");
}

/// Tokens in settings can be references: the admin area's under one folder
/// only, a project's read as that project, which a job can't pass for.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn stored_tokens_from_secret_storage(pool: sqlx::PgPool) {
    use forgust_server::services::stored_secrets::{Owner, open};
    let Some(bao) = Bao::start().await else { return };
    let id = bao.id.clone();
    let srv = TestServer::start_with(pool, |c| {
        bao.config(c);
        c.secret_storage.admin_path = format!("secret/{}/admin", bao.id);
        c.secret_storage.project_role = "projects".into();
        c.features.webhooks_allow_local = true;
    })
    .await;
    let (admin, owner) = (srv.user("root", true).await, srv.user("alice", false).await);
    bao.trust(&srv, json!({ "project_path": "alice/app" })).await;
    bao.trust_projects().await;
    let mut projects = Vec::new();
    for path in ["app", "other"] {
        projects.push(owner.ok_post("/api/v1/projects", json!({ "name": path, "path": path })).await["id"].as_i64().unwrap());
    }
    bao.put("forgust", json!({ "db": "the-database-password" })).await;
    bao.put("admin/registry", json!({ "password": "for-every-project" })).await;
    for p in &projects {
        bao.put(&format!("projects/{p}/hook"), json!({ "secret": format!("of-{p}") })).await;
    }

    // the admin area: under its folder, not what else Forgust can read
    let rules = "/api/v1/admin/renovate/host_rules";
    let rule = |at: &str| json!({ "match_host": "npm.example.com", "password": format!("secretref:secret/{id}/{at}") });
    let (status, why) = admin.post(rules, rule("forgust#db")).await;
    assert_eq!(status, 400, "{why}");
    assert!(why.to_string().contains("admin_path") && !why.to_string().contains("the-database-password"), "{why}");
    assert_eq!(admin.post(rules, rule("admin/registry#nope")).await.0, 400);
    admin.ok_post(rules, rule("admin/registry#password")).await;
    let sealed: String = sqlx::query_scalar("SELECT password_enc FROM renovate_host_rules").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(open(&srv.state, Owner::Instance, &sealed).await.unwrap(), "for-every-project");
    // Forgust's own session revoked: it signs in again
    bao.call("POST", &format!("sys/leases/revoke-prefix/auth/approle-{id}/login"), json!({})).await;
    assert_eq!(open(&srv.state, Owner::Instance, &sealed).await.unwrap(), "for-every-project");

    // a project's: its own only, and what is sent is signed with it
    let (tx, mut got) = tokio::sync::mpsc::unbounded_channel::<(String, Bytes)>();
    let app = axum::Router::new().fallback(move |h: axum::http::HeaderMap, body: Bytes| {
        let _ = tx.send((h["x-forgust-signature"].to_str().unwrap().into(), body));
        async {}
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let hooks = format!("/api/v1/projects/{}/hooks", projects[0]);
    let hook = |of: i64| json!({ "url": to, "events": ["push"], "secret": format!("secretref:secret/{id}/projects/{of}/hook#secret") });
    let (status, why) = owner.post(&hooks, hook(projects[1])).await;
    assert_eq!(status, 400, "{why}");
    assert!(why.to_string().contains("403"), "{why}");
    // a malformed Standard Webhooks secret is refused behind a reference too
    let own = format!("projects/{}/hook", projects[0]);
    bao.put(&own, json!({ "secret": "whsec_short" })).await;
    let (status, why) = owner.post(&hooks, hook(projects[0])).await;
    assert_eq!(status, 400, "{why}");
    assert!(why.to_string().contains("whsec_") && !why.to_string().contains("whsec_short"), "{why}");
    bao.put(&own, json!({ "secret": format!("of-{}", projects[0]) })).await;
    owner.ok_post(&hooks, hook(projects[0])).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    push_files(&srv, &work, "alice", "alice/app", "main", &[("a.txt", "a\n")], "one").await;
    let (signature, body) = tokio::time::timeout(Duration::from_secs(20), got.recv()).await.unwrap().unwrap();
    assert_eq!(signature, forgust_server::services::webhooks::sign(&format!("of-{}", projects[0]), &body));

    // a job's token has the audience and the project, but is no project's
    let login = |role: &'static str, jwt: String| {
        let url = format!("{}/v1/auth/jwt-{id}/login", env("FORGUST_TEST_OPENBAO", "http://127.0.0.1:8210"));
        async move { reqwest::Client::new().post(url).json(&json!({ "role": role, "jwt": jwt })).send().await.unwrap().status().as_u16() }
    };
    let project = forgust_db::projects::find(&srv.state.db, projects[0]).await.unwrap().unwrap();
    let own = forgust_server::ci::oidc::project_token(&srv.state, &project, "secret-storage").await.unwrap();
    assert_eq!(login("projects", own).await, 200);
    let mut runner = common::scripted_runner::project_runner_of(&srv, &owner, projects[0], &[], true).await;
    let ci =
        "on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    id-tokens: { BAO: { aud: secret-storage } }\n    steps: [{ run: x }]\n";
    push_files(&srv, &work, "alice", "alice/app", "main", &[(".forgust/workflows/ci.yml", ci)], "ci").await;
    let jwt = runner.next().await.value("BAO").unwrap().to_string();
    assert_eq!(login("jobs", jwt.clone()).await, 200);
    assert_eq!(login("projects", jwt).await, 400);
}
