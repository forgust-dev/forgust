//! Hardening left from the security review (headers, the image proxy,
//! limits on anonymous reads, reauthentication without a password, what user
//! search shows, live streams that follow access, the session policy).

mod common;

use std::time::Duration;

use common::*;
use serde_json::json;

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn security_headers_everywhere(pool: sqlx::PgPool) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.html"),
        "<!doctype html><html><head><script>var theme = 1;</script><script type=\"module\" src=\"/assets/a.js\"></script></head></html>",
    )
    .unwrap();
    let static_dir = dir.path().to_path_buf();
    let srv = TestServer::start_with(pool, move |c| c.server.static_dir = static_dir).await;
    let http = reqwest::Client::new();

    // the web app: its own scripts plus the inline one, by hash; no framing;
    // images only from here (others come through the proxy)
    let r = http.get(format!("{}/some/page", srv.base)).send().await.unwrap();
    let csp = r.headers()["content-security-policy"].to_str().unwrap().to_string();
    use base64::Engine;
    use sha2::Digest;
    let hash = base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(b"var theme = 1;"));
    assert!(csp.contains(&format!("script-src 'self' 'sha256-{hash}';")), "{csp}");
    assert!(csp.contains("frame-ancestors 'none'") && csp.contains("img-src 'self' data: blob:;"), "{csp}");
    assert_eq!(r.headers()["x-frame-options"], "DENY");
    assert_eq!(r.headers()["x-content-type-options"], "nosniff");
    assert!(r.headers().get("strict-transport-security").is_none(), "no HSTS over plain http");

    // anything else (API JSON) gets a locked-down policy
    let r = http.get(format!("{}/api/v1/version", srv.base)).send().await.unwrap();
    assert_eq!(r.headers()["content-security-policy"], "default-src 'none'; frame-ancestors 'none'; sandbox");
    assert_eq!(r.headers()["referrer-policy"], "strict-origin-when-cross-origin");
}

/// The web app's files go compressed to whoever reads it, as the build left them beside each one.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_app_s_files_are_sent_compressed(pool: sqlx::PgPool) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    for (name, bytes) in [("a.js", "as built"), ("a.js.br", "in brotli"), ("a.js.gz", "in gzip"), ("b.js", "alone")] {
        std::fs::write(dir.path().join("assets").join(name), bytes).unwrap();
    }
    let static_dir = dir.path().to_path_buf();
    let srv = TestServer::start_with(pool, move |c| c.server.static_dir = static_dir).await;
    let http = reqwest::Client::builder().no_gzip().no_brotli().build().unwrap();
    for (file, accepts, encoding, body) in [
        ("a.js", "gzip, deflate, br, zstd", Some("br"), "in brotli"),
        // over plain HTTP a browser reads gzip alone
        ("a.js", "gzip, deflate", Some("gzip"), "in gzip"),
        ("a.js", "identity", None, "as built"),
        ("b.js", "gzip, deflate, br, zstd", None, "alone"),
    ] {
        let r = http.get(format!("{}/assets/{file}", srv.base)).header("accept-encoding", accepts).send().await.unwrap();
        assert_eq!(r.headers().get("content-encoding").map(|v| v.to_str().unwrap()), encoding, "{file} {accepts}");
        assert_eq!(r.headers()["vary"], "accept-encoding", "{file} {accepts}");
        assert_eq!(r.headers()["cache-control"], "public, max-age=31536000, immutable");
        assert!(r.headers()["content-type"].to_str().unwrap().contains("javascript"), "{:?}", r.headers());
        assert_eq!(r.text().await.unwrap(), body, "{file} {accepts}");
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn https_instances_send_hsts_and_metrics_can_need_a_token(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.server.external_url = "https://forge.example.com".into();
        c.security.image_proxy = false;
        c.telemetry.metrics_token = "scrape-me".into();
    })
    .await;
    let http = reqwest::Client::new();
    let r = http.get(format!("{}/health", srv.base)).send().await.unwrap();
    assert_eq!(r.headers()["strict-transport-security"], "max-age=31536000");
    // /metrics: refused without the token (with it, the test server has no metrics at all)
    assert_eq!(http.get(format!("{}/metrics", srv.base)).send().await.unwrap().status(), 401);
    assert_eq!(http.get(format!("{}/metrics", srv.base)).bearer_auth("wrong").send().await.unwrap().status(), 401);
    assert_eq!(http.get(format!("{}/metrics", srv.base)).bearer_auth("scrape-me").send().await.unwrap().status(), 404);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn metrics_without_a_token_are_not_served_through_a_proxy(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool.clone(), |c| {
        c.telemetry.metrics_token = String::new();
        c.server.trusted_proxies = Vec::new();
    })
    .await;
    let http = reqwest::Client::new();
    let metrics = format!("{}/metrics", srv.base);
    // a scraper on this host connecting directly: let through (the test server has no metrics: 404)
    assert_eq!(http.get(&metrics).send().await.unwrap().status(), 404);
    // forwarded by a reverse proxy: refused
    for (h, v) in [("x-forwarded-for", "203.0.113.7"), ("forwarded", "for=203.0.113.7"), ("x-real-ip", "203.0.113.7")] {
        assert_eq!(http.get(&metrics).header(h, v).send().await.unwrap().status(), 403, "{h}");
    }
    // from a trusted proxy that forwards no header at all: refused too
    let srv = TestServer::start_with(pool.clone(), |c| c.telemetry.metrics_token = String::new()).await;
    assert_eq!(http.get(format!("{}/metrics", srv.base)).send().await.unwrap().status(), 403);
    // an instance others reach (not localhost): a direct scraper needs the token too, since a proxy
    // that is not listed and forwards no header looks like one
    let srv = TestServer::start_with(pool, |c| {
        c.server.external_url = "https://forge.example.com".into();
        c.telemetry.metrics_token = String::new();
        c.server.trusted_proxies = Vec::new();
    })
    .await;
    assert_eq!(http.get(format!("{}/metrics", srv.base)).send().await.unwrap().status(), 403);
}

/// An image host on loopback: a PNG, a redirect to it, and a page that is not an image.
async fn image_host() -> String {
    use axum::http::header;
    use axum::response::IntoResponse;
    let app = axum::Router::new()
        .route("/a.png", axum::routing::get(|| async { ([(header::CONTENT_TYPE, "image/png")], b"\x89PNG fake".to_vec()).into_response() }))
        .route("/moved", axum::routing::get(|| async { axum::response::Redirect::temporary("/a.png") }))
        .route("/page", axum::routing::get(|| async { ([(header::CONTENT_TYPE, "text/html")], "<script>x</script>").into_response() }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

fn proxied(html: &str) -> String {
    let start = html.find("/-/image/").unwrap_or_else(|| panic!("no proxied image in {html}"));
    html[start..].split('"').next().unwrap().to_string()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn markdown_images_come_through_the_proxy(pool: sqlx::PgPool) {
    let host = image_host().await;
    // its own switch: allowing local webhooks does not open the proxy to them
    let srv = TestServer::start_with(pool, |c| {
        c.features.webhooks_allow_local = true;
        c.features.image_proxy_allow_local = true;
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let (org, sub, project) = org_project(&owner).await;
    let render = |text: String| {
        let owner = owner.clone();
        async move {
            owner.ok_post(&format!("/api/v1/projects/{project}/markdown"), json!({ "text": text })).await["html"]
                .as_str()
                .unwrap()
                .to_string()
        }
    };
    let html = render(format!("![a]({host}/a.png) ![b](/-/project/{project}/uploads/x/b.png)")).await;
    assert!(!html.contains(&host), "the image host never reaches the page: {html}");
    assert!(html.contains(&format!("/-/project/{project}/uploads/x/b.png")), "images on this instance stay as they are: {html}");
    let http = reqwest::Client::new();
    let path = proxied(&html);
    let r = http.get(format!("{}{path}", srv.base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "image/png");
    assert!(r.headers()["content-security-policy"].to_str().unwrap().contains("sandbox"));
    assert_eq!(r.bytes().await.unwrap().as_ref(), b"\x89PNG fake");
    // a redirect is followed (and checked again)
    let path = proxied(&render(format!("![m]({host}/moved)")).await);
    assert_eq!(http.get(format!("{}{path}", srv.base)).send().await.unwrap().status(), 200);
    // not an image: nothing is passed on
    let path = proxied(&render(format!("![p]({host}/page)")).await);
    assert_eq!(http.get(format!("{}{path}", srv.base)).send().await.unwrap().status(), 502);
    // signed out, a preview of a public project links no proxied image: the server would
    // fetch whatever an anonymous visitor writes
    for g in [org, sub] {
        owner.ok_put(&format!("/api/v1/groups/{g}"), json!({ "name": format!("g{g}"), "description": "", "visibility": "public" })).await;
    }
    owner.ok_put(&format!("/api/v1/projects/{project}"), json!({ "name": "api", "description": "", "visibility": "public" })).await;
    let anonymous = Client::new(&srv.base)
        .ok_post(&format!("/api/v1/projects/{project}/markdown"), json!({ "text": format!("![a]({host}/a.png)") }))
        .await;
    assert!(!anonymous["html"].as_str().unwrap().contains("/-/image/"), "{anonymous}");
    assert!(proxied(&render(format!("![a]({host}/a.png)")).await).starts_with("/-/image/"), "signed in, still proxied");
    // only URLs the server signed
    let forged = format!("/-/image/AAAA/{}", path.rsplit('/').next().unwrap());
    assert_eq!(http.get(format!("{}{forged}", srv.base)).send().await.unwrap().status(), 404);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_proxy_refuses_internal_addresses(pool: sqlx::PgPool) {
    let host = image_host().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let html = owner.ok_post(&format!("/api/v1/projects/{project}/markdown"), json!({ "text": format!("![a]({host}/a.png)") })).await;
    let path = proxied(html["html"].as_str().unwrap());
    assert_eq!(reqwest::get(format!("{}{path}", srv.base)).await.unwrap().status(), 502);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn anonymous_expensive_reads_are_limited(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.limits.anonymous_heavy_reads_per_minute = 3).await;
    let owner = srv.user("olivia", false).await;
    let g = owner.ok_post("/api/v1/groups", json!({ "name": "Open", "path": "open", "visibility": "public" })).await;
    let p =
        owner.ok_post("/api/v1/projects", json!({ "name": "Site", "path": "site", "namespace_id": g["id"], "visibility": "public" })).await;
    let work = srv.work_dir("site");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "open/site"), "main"]).await);
    wait_jobs(&srv.state).await;
    let anon = Client::new(&srv.base);
    let commits = format!("/api/v1/projects/{}/repository/commits", p["id"]);
    for _ in 0..3 {
        assert_eq!(anon.get(&commits).await.0, 200);
    }
    let (s, body) = anon.get(&format!("/api/v1/projects/{}/repository/blame?path=README.md", p["id"])).await;
    assert_eq!(s, 429, "{body}");
    // signed-in people are not counted
    for _ in 0..5 {
        assert_eq!(owner.get(&commits).await.0, 200);
    }
}

/// A session for `user_id` signed in `age` ago, as a client.
async fn session_aged(srv: &TestServer, user_id: i64, age: chrono::Duration) -> Client {
    let token = format!("test-session-{user_id}-{}", age.num_seconds());
    let hash = forgust_server::crypto::token_hash(&token);
    forgust_db::sessions::create(&srv.state.db, &hash, user_id, "csrf-x", None, None, chrono::Utc::now() + chrono::Duration::days(1))
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET authenticated_at = now() - make_interval(secs => $1) WHERE token_hash = $2")
        .bind(age.num_seconds() as f64)
        .bind(&hash)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let mut c = Client::new(&srv.base);
    c.cookie = Some(format!("{}={token}", forgust_server::auth::SESSION_COOKIE));
    c.csrf = Some("csrf-x".into());
    c
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn accounts_without_a_password_reauthenticate_by_signing_in(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let mut tx = srv.state.db.begin().await.unwrap();
    let u = forgust_server::services::users::create(
        &mut tx,
        forgust_server::services::users::CreateUser {
            username: "sso",
            email: "sso@example.com",
            name: "",
            password: None,
            is_admin: false,
            email_verified: true,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // an old session (a stolen cookie) cannot add a password or drop 2FA
    let old = session_aged(&srv, u.id, chrono::Duration::hours(2)).await;
    let (s, body) = old.put("/api/v1/user/password", json!({ "current": "", "new": "a-brand-new-password" })).await;
    assert_eq!(s, 403, "{body}");
    assert!(body["message"].as_str().unwrap().contains("sign in again"), "{body}");
    assert_eq!(old.post("/api/v1/user/two_factor/disable", json!({ "password": "" })).await.0, 403);
    // right after signing in, it can
    let fresh = session_aged(&srv, u.id, chrono::Duration::minutes(1)).await;
    let (s, body) = fresh.put("/api/v1/user/password", json!({ "current": "", "new": "a-brand-new-password" })).await;
    assert_eq!(s, 200, "{body}");
    // from now on the password is what counts
    let (s, _) = fresh.post("/api/v1/user/two_factor/disable", json!({ "password": "" })).await;
    assert_eq!(s, 403);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn user_search_hides_admin_and_state(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let olivia = srv.user("olivia", false).await;
    let found = olivia.ok_get("/api/v1/users?search=root").await;
    let root = found.as_array().unwrap().iter().find(|u| u["username"] == "root").unwrap();
    assert!(root["is_admin"].is_null() && root["state"].is_null(), "{root}");
    let found = admin.ok_get("/api/v1/users?search=root").await;
    let root = found.as_array().unwrap().iter().find(|u| u["username"] == "root").unwrap();
    assert_eq!((root["is_admin"].as_bool(), root["state"].as_str()), (Some(true), Some("active")));
    assert_eq!(olivia.ok_get("/api/v1/user").await["is_admin"], false);
}

/// The next chunk of an SSE stream, if one comes within 2 s.
async fn next_event<S: futures::Stream<Item = reqwest::Result<bytes::Bytes>> + Unpin>(s: &mut S) -> Option<String> {
    let chunk = tokio::time::timeout(Duration::from_secs(2), futures::StreamExt::next(s)).await.ok().flatten()?;
    Some(String::from_utf8_lossy(&chunk.unwrap()).into_owned())
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn live_streams_follow_access(pool: sqlx::PgPool) {
    use forgust_server::events::Event;
    let srv = TestServer::start_with(pool, |c| c.limits.events_recheck_secs = 0).await;
    let owner = srv.user("olivia", false).await;
    let dave = srv.user("dave", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let resp = dave
        .http
        .get(format!("{}/api/v1/events?projects={project}", srv.base))
        .header("cookie", dave.cookie.clone().unwrap())
        .send()
        .await
        .unwrap();
    let mut stream = resp.bytes_stream();
    srv.state.events.publish(Event::Push { project_id: project, refs: vec!["refs/heads/a".into()] });
    let got = next_event(&mut stream).await.expect("a member hears about pushes");
    assert!(got.contains("refs/heads/a"), "{got}");
    let did = dave.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let (s, body) = owner.delete(&format!("/api/v1/projects/{project}/members/{did}")).await;
    assert_eq!(s, 200, "{body}");
    srv.state.events.publish(Event::Push { project_id: project, refs: vec!["refs/heads/b".into()] });
    let got: Option<String> = next_event(&mut stream).await;
    assert!(got.as_deref().is_none_or(|t| !t.contains("refs/heads/b")), "a removed member hears nothing more: {got:?}");
}

/// Over https the session cookie is `__Host-` prefixed (a sibling subdomain
/// cannot plant or replace it); the plain name is then ignored.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn https_sessions_use_a_host_only_cookie(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.security.cookie_secure = true).await;
    srv.user("olivia", false).await;
    let r = Client::new(&srv.base)
        .http
        .post(format!("{}/api/v1/auth/login", srv.base))
        .json(&json!({ "login": "olivia", "password": password("olivia") }))
        .send()
        .await
        .unwrap();
    let set = r.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(
        set.starts_with("__Host-forgust_session=") && set.contains("Secure") && set.contains("Path=/") && !set.contains("Domain"),
        "{set}"
    );
    let token = set.split(';').next().unwrap().split_once('=').unwrap().1.to_string();
    let get = |cookie: String| {
        let base = srv.base.clone();
        async move { reqwest::Client::new().get(format!("{base}/api/v1/session")).header("cookie", cookie).send().await.unwrap().status() }
    };
    assert_eq!(get(format!("__Host-forgust_session={token}")).await, 200);
    assert_eq!(get(format!("forgust_session={token}")).await, 401, "the unprefixed name is not read over https");
}

/// Move a session's sign-in and last request `age` into the past.
async fn age_session(srv: &TestServer, id: i64, signed_in: chrono::Duration, last_seen: chrono::Duration) {
    sqlx::query(
        "UPDATE sessions SET created_at = now() - make_interval(secs => $2), last_seen_at = now() - make_interval(secs => $3) WHERE id = $1",
    )
    .bind(id)
    .bind(signed_in.num_seconds() as f64)
    .bind(last_seen.num_seconds() as f64)
    .execute(&srv.state.db)
    .await
    .unwrap();
}

/// The id of the session a client signs in with.
async fn session_id(c: &Client) -> i64 {
    let list = c.ok_get("/api/v1/user/sessions").await;
    list.as_array().unwrap().iter().find(|s| s["current"] == true).unwrap()["id"].as_i64().unwrap()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn session_policy_ends_idle_and_old_sessions_and_lists_them(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let ann = srv.user("ann", false).await;
    let ann_id = srv.user_id("ann").await;

    // the policy: 8 hours idle and the configuration's 14 days, by default
    let mut settings = admin.ok_get("/api/v1/admin/settings").await;
    assert_eq!(
        (settings["session_idle_timeout_minutes"].as_i64(), settings["session_max_lifetime_hours"].as_i64()),
        (Some(480), Some(336))
    );
    for (field, bad) in [("session_idle_timeout_minutes", 5), ("session_idle_timeout_minutes", 50_000), ("session_max_lifetime_hours", 0)] {
        let mut body = settings.clone();
        body[field] = bad.into();
        assert_eq!(admin.put("/api/v1/admin/settings", body).await.0, 400, "{field} = {bad}");
    }

    // a second device: both listed, the one asking marked
    let mut laptop = Client::new(&srv.base);
    laptop.login("ann", &password("ann")).await;
    let list = ann.ok_get("/api/v1/user/sessions").await;
    assert_eq!(list.as_array().unwrap().len(), 2, "{list}");
    assert_eq!(list.as_array().unwrap().iter().filter(|s| s["current"] == true).count(), 1);
    let phone_id = session_id(&ann).await;
    let laptop_id = session_id(&laptop).await;

    // idle past the timeout: refused at once, then swept with its reason
    age_session(&srv, laptop_id, chrono::Duration::hours(9), chrono::Duration::hours(9)).await;
    assert_eq!(laptop.get("/api/v1/user").await.0, 401);
    assert_eq!(ann.ok_get("/api/v1/user/sessions").await.as_array().unwrap().len(), 1);
    admin.ok_post("/api/v1/admin/tasks/cleanup", json!({})).await;
    wait_jobs(&srv.state).await;
    let expired = srv.audit_events("session_expired").await;
    assert_eq!((expired.len(), expired[0].2["reason"].as_str(), expired[0].2["session_id"].as_i64()), (1, Some("idle"), Some(laptop_id)));

    // an open page's own refreshes do not keep a session alive; the person's requests do
    let last_seen = |id: i64| {
        let db = srv.state.db.clone();
        async move {
            sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>("SELECT last_seen_at FROM sessions WHERE id = $1")
                .bind(id)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };
    age_session(&srv, phone_id, chrono::Duration::hours(1), chrono::Duration::minutes(10)).await;
    let before = last_seen(phone_id).await;
    assert_eq!(ann.get("/api/v1/user").await.0, 200);
    assert_eq!(last_seen(phone_id).await, before, "a request the page made by itself");
    let r = ann.req(reqwest::Method::GET, "/api/v1/user").header("x-forgust-active", "1").send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(last_seen(phone_id).await > before, "a request the person made");

    // no idle timeout: only the lifetime counts
    settings["session_idle_timeout_minutes"] = 0.into();
    admin.ok_put("/api/v1/admin/settings", settings.clone()).await;
    age_session(&srv, phone_id, chrono::Duration::days(3), chrono::Duration::days(3)).await;
    assert_eq!(ann.get("/api/v1/user").await.0, 200);

    // a shorter lifetime applies to sessions already open
    settings["session_max_lifetime_hours"] = 48.into();
    admin.ok_put("/api/v1/admin/settings", settings.clone()).await;
    assert_eq!(ann.get("/api/v1/user").await.0, 401);
    admin.ok_post("/api/v1/admin/tasks/cleanup", json!({})).await;
    wait_jobs(&srv.state).await;
    let expired = srv.audit_events("session_expired").await;
    assert_eq!((expired.len(), expired[1].2["reason"].as_str()), (2, Some("lifetime")));
    // and to new ones: their end is at most 48 hours away
    let mut ann = Client::new(&srv.base);
    ann.login("ann", &password("ann")).await;
    let s = &ann.ok_get("/api/v1/user/sessions").await[0];
    let ends = chrono::DateTime::parse_from_rfc3339(s["ends_at"].as_str().unwrap()).unwrap();
    assert!(ends <= chrono::Utc::now() + chrono::Duration::hours(48), "{s}");

    // signing out one other session, not the one in use
    let mut tablet = Client::new(&srv.base);
    tablet.login("ann", &password("ann")).await;
    let tablet_id = session_id(&tablet).await;
    let own = session_id(&ann).await;
    assert_eq!(ann.delete(&format!("/api/v1/user/sessions/{own}")).await.0, 400);
    assert_eq!(ann.delete(&format!("/api/v1/user/sessions/{}", session_id(&admin).await)).await.0, 404, "someone else's");
    assert_eq!(ann.delete(&format!("/api/v1/user/sessions/{tablet_id}")).await.0, 200);
    assert_eq!(tablet.get("/api/v1/user").await.0, 401);
    let revoked = srv.audit_events("session_revoked").await;
    assert_eq!((revoked[0].1, revoked[0].2["session_id"].as_i64()), (Some(ann_id), Some(tablet_id)));

    // every other one
    for _ in 0..2 {
        Client::new(&srv.base).login("ann", &password("ann")).await;
    }
    assert_eq!(ann.delete("/api/v1/user/sessions").await.1["revoked"], 2);
    assert_eq!(ann.ok_get("/api/v1/user/sessions").await.as_array().unwrap().len(), 1);
    assert_eq!(srv.audit_events("sessions_revoked").await[0].2["count"], 2);

    // an administrator sees them and ends one; not with a token, not their own here
    let mut desk = Client::new(&srv.base);
    desk.login("ann", &password("ann")).await;
    let desk_id = session_id(&desk).await;
    assert_eq!(ann.get(&format!("/api/v1/admin/users/{ann_id}/sessions")).await.0, 403);
    let listed = admin.ok_get(&format!("/api/v1/admin/users/{ann_id}/sessions")).await;
    assert_eq!(listed.as_array().unwrap().len(), 2, "{listed}");
    assert!(listed[0].get("current").is_none());
    assert_eq!(admin.delete(&format!("/api/v1/admin/users/{ann_id}/sessions/{desk_id}")).await.0, 200);
    assert_eq!(desk.get("/api/v1/user").await.0, 401);
    assert_eq!(admin.delete(&format!("/api/v1/admin/users/{ann_id}/sessions/{desk_id}")).await.0, 404);
    let root_id = srv.user_id("root").await;
    let mine = session_id(&admin).await;
    assert_eq!(admin.delete(&format!("/api/v1/admin/users/{root_id}/sessions/{mine}")).await.0, 400);
    assert_eq!(srv.audit_events("session_revoked").await.len(), 2);

    // the users list counts only what is live under the policy
    let mut stale = Client::new(&srv.base);
    stale.login("ann", &password("ann")).await;
    age_session(&srv, session_id(&stale).await, chrono::Duration::hours(1), chrono::Duration::hours(1)).await;
    settings["session_idle_timeout_minutes"] = 30.into();
    admin.ok_put("/api/v1/admin/settings", settings).await;
    let users = admin.ok_get("/api/v1/admin/users?search=ann").await;
    assert_eq!(users[0]["sessions"], 1, "{users}");
    // signing out everywhere says how many
    admin.ok_post(&format!("/api/v1/admin/users/{ann_id}/sign_out"), json!({})).await;
    assert_eq!(srv.audit_events("sessions_revoked").await[1].2["count"], 2, "the stale one too");
}

/// A personal access token describes itself, whatever its scopes, and one that
/// stopped working says why (revoked, expired) in the 401 and its challenge.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_token_describes_itself_and_says_why_it_was_refused(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let tess = srv.user("tess", false).await;
    let tok = |scopes: serde_json::Value| {
        let tess = tess.clone();
        async move {
            tess.ok_post("/api/v1/user/tokens", json!({ "name": "ci", "scopes": scopes })).await["token"].as_str().unwrap().to_string()
        }
    };
    let repo_token = tok(json!(["read_repository"])).await;
    let repo = Client::with_token(&srv.base, &repo_token);
    assert_eq!(repo.get("/api/v1/user").await.0, 403, "read_repository alone reads no API");
    let previous_use: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "UPDATE personal_access_tokens SET last_used_at = now() - interval '30 days' WHERE token_hash = $1 RETURNING last_used_at",
    )
    .bind(forgust_server::crypto::token_hash(&repo_token))
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    let me = repo.ok_get("/api/v1/user/tokens/self").await;
    assert_eq!(
        (me["name"].as_str(), me["scopes"].clone(), me["token_prefix"].as_str()),
        (Some("ci"), json!(["read_repository"]), Some(forgust_server::crypto::token_prefix(&repo_token).as_str())),
        "{me}"
    );
    assert!(me.get("token_hash").is_none());
    assert_eq!((me["revoked"].as_bool(), me["user_id"].is_i64()), (Some(false), true), "{me}");
    assert_eq!(me["last_used_at"], json!(previous_use));
    let tracked = repo.ok_get("/api/v1/user/tokens/self").await;
    assert!(serde_json::from_value::<chrono::DateTime<chrono::Utc>>(tracked["last_used_at"].clone()).unwrap() > previous_use);
    let (status, body) = tess.get("/api/v1/user/tokens/self").await;
    assert_eq!(status, 400, "a browser session has no token to describe: {body}");

    // revoked: the 401 says so, in the body and in the challenge
    tess.delete(&format!("/api/v1/user/tokens/{}", me["id"])).await;
    let resp = repo.req(reqwest::Method::GET, "/api/v1/user/tokens/self").send().await.unwrap();
    assert_eq!(resp.status(), 401);
    let challenge = resp.headers()["www-authenticate"].to_str().unwrap().to_string();
    assert_eq!(challenge, r#"Bearer error="invalid_token", error_description="token revoked""#);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!((body["error"].as_str(), body["message"].as_str()), (Some("invalid_token"), Some("token revoked")));

    // expired
    let api_token = tok(json!(["api"])).await;
    let api = Client::with_token(&srv.base, &api_token);
    let id = api.ok_get("/api/v1/user/tokens/self").await["id"].as_i64().unwrap();
    sqlx::query("UPDATE personal_access_tokens SET expires_at = now() - interval '1 day' WHERE id = $1")
        .bind(id)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let (status, body) = api.get("/api/v1/user").await;
    assert_eq!((status, body["message"].as_str()), (401, Some("token expired")));

    // a token never issued is only unauthorized, without a reason
    let stranger = Client::with_token(&srv.base, &format!("{}zzzz", &api_token[..api_token.len() - 4]));
    let resp = stranger.req(reqwest::Method::GET, "/api/v1/user").send().await.unwrap();
    assert_eq!(resp.status(), 401);
    assert!(resp.headers().get("www-authenticate").is_none());
}

/// A server that stops does not wait for the open tabs: each holds a stream of
/// events, which would end minutes later.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_open_tab_does_not_hold_a_stopping_server(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let ana = srv.user("ana", false).await;
    let tab = ana.http.get(format!("{}/api/v1/events", srv.base)).header("cookie", ana.cookie.clone().unwrap()).send().await.unwrap();
    assert_eq!(tab.headers()["content-type"], "text/event-stream");
    srv.state.stopping.cancel();
    let limit = std::time::Duration::from_secs(5);
    // the tab's stream ends as an answer does, not cut
    tokio::time::timeout(limit, tab.bytes()).await.expect("the stream goes on").unwrap();
    tokio::time::timeout(limit, srv.http).await.expect("the server still waits").unwrap();
}
