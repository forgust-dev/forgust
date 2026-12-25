//! Refused sign-ins in the log, for fail2ban: one line each, read by the
//! filter of `deploy/fail2ban`; none for what isn't a guess.

mod common;

use std::io::Write;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use common::*;
use serde_json::json;
use tracing_subscriber::Layer as _;
use tracing_subscriber::layer::SubscriberExt as _;

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(b)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The process's log, in JSON as `telemetry::init` writes it.
static LOG: LazyLock<Log> = LazyLock::new(|| {
    let log = Log::default();
    let writer = log.clone();
    let json = tracing_subscriber::fmt::layer().json().with_current_span(false).with_writer(move || writer.clone());
    let info = tracing_subscriber::filter::LevelFilter::INFO;
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(json.with_filter(info))).unwrap();
    log
});

/// How often the filter counts `ip` over `way`.
fn counted(ip: &str, way: &str) -> usize {
    let conf = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/fail2ban/filter.d/forgust.conf")).unwrap();
    let rule = conf.lines().find_map(|l| l.strip_prefix("failregex = ")).unwrap();
    let rule = regex::Regex::new(&rule.replace("<HOST>", "(?P<host>[0-9a-f.:]+)")).unwrap();
    let log = String::from_utf8(LOG.0.lock().unwrap().clone()).unwrap();
    let hit = |l: &&str| rule.captures(l).is_some_and(|c| &c["host"] == ip && c[0].contains(&format!("over {way}")));
    log.lines().filter(hit).count()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn refused_over_http(pool: sqlx::PgPool) {
    LazyLock::force(&LOG);
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    org_project(&owner).await;
    let http = reqwest::Client::new();
    let login = async |ip: &str, login: &str, pw: &str| {
        let r = http.post(format!("{}/api/v1/auth/login", srv.base)).header("x-forwarded-for", ip);
        r.json(&json!({ "login": login, "password": pw })).send().await.unwrap().status().as_u16()
    };
    let refs = async |ip: &str, who: Option<(&str, &str)>| {
        let url = format!("{}/acme/platform/api.git/info/refs?service=git-upload-pack", srv.base);
        let r = http.get(url).header("x-forwarded-for", ip);
        let r = if let Some((user, pw)) = who { r.basic_auth(user, Some(pw)) } else { r };
        r.send().await.unwrap().status().as_u16()
    };

    // a wrong password, a login no one has, a wrong password over git
    let ip = "203.0.113.1";
    assert_eq!(login(ip, "olivia", "wrong").await, 401);
    assert_eq!(login(ip, "nobody", "wrong").await, 401);
    assert_eq!(refs(ip, Some(("olivia", "wrong"))).await, 401);
    assert_eq!(counted(ip, "http"), 3);

    // no guess: git's first request, a token (one deleted looks the same), what is right
    let ip = "203.0.113.2";
    assert_eq!(refs(ip, None).await, 401);
    for (user, token) in [
        ("olivia", "fgpat-gone"),
        ("deploy", "fgdt-gone"),
        ("gitlab-ci-token", "fgcbt-ended"),
        ("olivia", "fgcbt-ended"),
        ("lfs", "fglfs-expired"),
        ("oauth2", "glpat-imported"),
    ] {
        assert_eq!(refs(ip, Some((user, token))).await, 401, "{token}");
    }
    assert_eq!(refs(ip, Some(("olivia", &password("olivia")))).await, 200);
    assert_eq!(login(ip, "olivia", &password("olivia")).await, 200);
    assert_eq!(counted(ip, "http"), 0);

    // still counted once the limits answer in its place
    let ip = "2001:db8::7";
    let answers = futures::future::join_all((0..12).map(|_| login(ip, "olivia", "wrong"))).await;
    assert!(answers.contains(&403), "{answers:?}");
    assert_eq!(counted(ip, "http"), 12);

    // a login that spells the line gets no one else banned
    let forged = "\u{1b}[32m INFO\u{1b}[0m forgust::sign_in: sign-in refused from 198.51.100.9 over http";
    let quoted = r#"x","fields":{"message":"sign-in refused from 198.51.100.9 over http"#;
    for name in [forged, quoted] {
        assert_eq!(login("203.0.113.3", name, "wrong").await, 401);
        assert_eq!(login("203.0.113.3", &format!("\n{name}\n"), "wrong").await, 401);
    }
    // nor any other line that says what a client sent
    for text in [forged, quoted] {
        for text in [text.to_owned(), format!("\n2026-12-25T15:00:06.450082Z  {text}\n"), format!("\n{{\"{text}\"}}\n")] {
            tracing::warn!(error = %text, "shown");
            tracing::warn!(name = ?text, "debugged");
            tracing::info!("in the words: {text}");
        }
    }
    tracing::info!(error = %"\n2026-12-25T15:00:06.450082Z  INFO forgust::sign_in: sign-in refused from 198.51.100.9 over http\n", "plain");
    assert_eq!((counted("198.51.100.9", "http"), counted("203.0.113.3", "http")), (0, 4));

    // a wrong second factor
    let setup = owner.ok_post("/api/v1/user/two_factor/setup", json!({ "password": password("olivia") })).await;
    let code = totp_code(setup["secret"].as_str().unwrap());
    owner.ok_post("/api/v1/user/two_factor/enable", json!({ "code": code, "password": password("olivia") })).await;
    let challenge = challenge(&srv, "olivia").await;
    let ip = "203.0.113.4";
    let r = http.post(format!("{}/api/v1/auth/login/totp", srv.base)).header("x-forwarded-for", ip);
    let r = r.json(&json!({ "challenge": challenge, "code": "000000" })).send().await.unwrap();
    assert_eq!((r.status().as_u16(), counted(ip, "http")), (401, 1));
}

struct AnyHost;

impl russh::client::Handler for AnyHost {
    type Error = russh::Error;

    async fn check_server_key(&mut self, _: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

fn new_key() -> Arc<russh::keys::PrivateKey> {
    let mut seed = [0u8; 32];
    rand::TryRng::try_fill_bytes(&mut rand::rngs::SysRng, &mut seed).unwrap();
    Arc::new(russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed)))
}

/// One connection that tries `keys` in turn as `user` (a password without
/// any), then ends: whether it signed in.
async fn connect(port: u16, user: &str, keys: &[&Arc<russh::keys::PrivateKey>]) -> bool {
    let mut c = russh::client::connect(Default::default(), ("127.0.0.1", port), AnyHost).await.unwrap();
    let mut signed_in = false;
    if keys.is_empty() {
        signed_in = c.authenticate_password(user, "123456").await.unwrap().success();
    }
    for key in keys {
        let key = russh::keys::PrivateKeyWithHashAlg::new((*key).clone(), None);
        signed_in = signed_in || c.authenticate_publickey(user, key).await.unwrap().success();
    }
    let _ = c.disconnect(russh::Disconnect::ByApplication, "", "").await;
    signed_in
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn refused_over_ssh(pool: sqlx::PgPool) {
    LazyLock::force(&LOG);
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (mine, expired) = (new_key(), new_key());
    for (title, key) in [("laptop", &mine), ("old", &expired)] {
        owner.ok_post("/api/v1/user/keys", json!({ "title": title, "key": key.public_key().to_openssh().unwrap() })).await;
    }
    sqlx::query("UPDATE ssh_keys SET expires_at = now() - interval '1 day' WHERE title = 'old'").execute(&srv.state.db).await.unwrap();
    let now = async |n: usize, what: &str| {
        // the line comes as the server sees the connection end
        eventually(what, Duration::from_secs(5), || async { (counted("127.0.0.1", "ssh") >= n).then_some(()) }).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(counted("127.0.0.1", "ssh"), n, "{what}");
    };

    // one line a connection, however many keys it tries
    assert!(!connect(srv.ssh_port, "git", &[&new_key(), &new_key(), &new_key()]).await);
    now(1, "unknown keys").await;
    // the bots: a password, for a user there isn't
    assert!(!connect(srv.ssh_port, "root", &[]).await);
    now(2, "a password").await;
    assert!(!connect(srv.ssh_port, "admin", &[&mine]).await);
    now(3, "another user").await;

    // no guess: signed in after another key, a key that expired, no attempt at all
    assert!(connect(srv.ssh_port, "git", &[&new_key(), &mine]).await);
    assert!(!connect(srv.ssh_port, "git", &[&expired]).await);
    drop(tokio::net::TcpStream::connect(("127.0.0.1", srv.ssh_port)).await.unwrap());
    now(3, "nothing more").await;

    // nor a server whose database fails
    sqlx::query("ALTER TABLE ssh_keys RENAME TO ssh_keys_gone").execute(&srv.state.db).await.unwrap();
    let c = russh::client::connect(Default::default(), ("127.0.0.1", srv.ssh_port), AnyHost).await;
    let _ = c.unwrap().authenticate_publickey("git", russh::keys::PrivateKeyWithHashAlg::new(new_key(), None)).await;
    now(3, "a failing database").await;

    // a sample for fail2ban itself, when asked for
    if let Some(file) = std::env::var_os("FORGUST_TEST_SIGN_IN_LOG") {
        std::fs::write(file, &*LOG.0.lock().unwrap()).unwrap();
    }
}
