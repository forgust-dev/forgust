//! Test harness: a full Forgust server (all roles) on ephemeral ports against a
//! throwaway database from `#[sqlx::test]`, driven over HTTP, git and SSH.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use forgust_server::app;
use forgust_server::config::Config;
use forgust_server::state::AppState;
use serde_json::{Value, json};

pub mod openbao;
pub mod scripted_runner;
#[allow(unused_imports)]
pub use scripted_runner::{
    DockerRunner, Outcome, RunningJob, ScriptedRunner, ShellRunner, builtin_pipeline_ended, docker_instance_runner, instance_runner,
    job_settled, project_runner_of, runner_binary, step_agent,
};

pub struct TestServer {
    pub state: AppState,
    pub base: String,
    pub ssh_port: u16,
    pub tmp: tempfile::TempDir,
    /// The HTTP server: ends once `state.stopping` is canceled and its answers are over.
    pub http: tokio::task::JoinHandle<()>,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

impl TestServer {
    pub async fn start(pool: sqlx::PgPool) -> TestServer {
        Self::start_with(pool, |_| {}).await
    }

    pub async fn start_with(pool: sqlx::PgPool, tweak: impl FnOnce(&mut Config)) -> TestServer {
        let tmp = tempfile::tempdir().unwrap();
        let mut base = Config::default();
        // empty: the server's own address, set per port below (a tweak may set its own)
        base.server.external_url = String::new();
        base.server.ssh_listen = "127.0.0.1:0".into();
        base.server.data_dir = tmp.path().join("data");
        base.server.static_dir = tmp.path().join("no-web");
        base.server.hooks_exe = Some(PathBuf::from(env!("CARGO_BIN_EXE_forgust")));
        base.telemetry.metrics = false;
        // a test may change the address
        base.server.listen = "127.0.0.1:{port}".into();
        // emails are kept in memory (`state.mailer.sent()`)
        base.email.smtp_url = "memory:".into();
        // never ask GitHub for releases: a test that wants it serves its own
        base.server.release_check_url = String::new();
        // nor the package registries (a test asks a fake one)
        base.install_card.crates_io_url = String::new();
        base.install_card.npm_url = String::new();
        base.install_card.pypi_url = String::new();
        tweak(&mut base);
        forgust_server::jobs::migrate(&pool).await.unwrap();
        // the free port can be taken by a parallel test before we bind it: try another
        for attempt in 1.. {
            let port = free_port();
            let mut cfg = base.clone();
            cfg.server.listen = cfg.server.listen.replace("{port}", &port.to_string());
            cfg.server.runner_tls_url = cfg.server.runner_tls_url.replace("{port}", &port.to_string());
            if cfg.server.external_url.is_empty() {
                cfg.server.external_url = format!("http://{}", cfg.server.listen);
            }
            let state = app::build_state(cfg, pool.clone(), None).await.unwrap();
            match app::start(state.clone()).await {
                Ok(running) => {
                    let ssh_port = running.ssh_addr.map(|a| a.port()).unwrap_or(0);
                    return TestServer { base: format!("http://{}", running.addr), state, ssh_port, tmp, http: running.http };
                }
                Err(e) if attempt < 5 && format!("{e:#}").contains("in use") => continue,
                Err(e) => panic!("test server did not start: {e:#}"),
            }
        }
        unreachable!()
    }

    pub fn host(&self) -> String {
        self.base.trim_start_matches("http://").to_string()
    }

    /// Create a user directly and return a signed-in API client.
    pub async fn user(&self, username: &str, admin: bool) -> Client {
        let mut tx = self.state.db.begin().await.unwrap();
        forgust_server::services::users::create(
            &mut tx,
            forgust_server::services::users::CreateUser {
                username,
                email: &format!("{username}@example.com"),
                name: "",
                password: Some(&password(username)),
                is_admin: admin,
                email_verified: true,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let mut c = Client::new(&self.base);
        c.login(username, &password(username)).await;
        c
    }

    /// `http://user:password@host/path.git`
    pub fn http_url(&self, user: &str, path: &str) -> String {
        format!("http://{user}:{}@{}/{path}.git", password(user), self.host())
    }

    pub fn http_url_token(&self, token: &str, path: &str) -> String {
        format!("http://oauth2:{token}@{}/{path}.git", self.host())
    }

    pub async fn user_id(&self, username: &str) -> i64 {
        sqlx::query_scalar("SELECT id FROM users WHERE username = $1").bind(username).fetch_one(&self.state.db).await.unwrap()
    }

    /// `(principal_kind, target_id, details)` of every `action` audit row, oldest first.
    pub async fn audit_events(&self, action: &str) -> Vec<(String, Option<i64>, Value)> {
        sqlx::query_as("SELECT principal_kind, target_id, details FROM audit_events WHERE action = $1 ORDER BY id")
            .bind(action)
            .fetch_all(&self.state.db)
            .await
            .unwrap()
    }

    pub fn work_dir(&self, name: &str) -> PathBuf {
        let d = self.tmp.path().join("work").join(name);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}

pub fn password(user: &str) -> String {
    format!("{user}-password-123")
}

#[derive(Clone)]
pub struct Client {
    pub base: String,
    pub http: reqwest::Client,
    pub cookie: Option<String>,
    pub csrf: Option<String>,
    pub token: Option<String>,
}

impl Client {
    pub fn new(base: &str) -> Client {
        Client {
            base: base.to_string(),
            http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap(),
            cookie: None,
            csrf: None,
            token: None,
        }
    }

    pub fn with_token(base: &str, token: &str) -> Client {
        let mut c = Client::new(base);
        c.token = Some(token.into());
        c
    }

    pub async fn login(&mut self, login: &str, password: &str) -> Value {
        let resp = self
            .http
            .post(format!("{}/api/v1/auth/login", self.base))
            .json(&json!({ "login": login, "password": password }))
            .send()
            .await
            .unwrap();
        self.take_session(resp).await
    }

    pub async fn take_session(&mut self, resp: reqwest::Response) -> Value {
        if let Some(c) = resp.headers().get("set-cookie") {
            self.cookie = Some(c.to_str().unwrap().split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        assert!(status.is_success(), "login failed: {status} {v}");
        if let Some(csrf) = v.pointer("/session/csrf_token").and_then(|x| x.as_str()) {
            self.csrf = Some(csrf.into());
        }
        v
    }

    pub fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut r = self.http.request(method, format!("{}{}", self.base, path));
        if let Some(c) = &self.cookie {
            r = r.header("cookie", c);
        }
        if let Some(c) = &self.csrf {
            r = r.header("x-csrf-token", c);
        }
        if let Some(t) = &self.token {
            r = r.header("private-token", t);
        }
        r
    }

    /// POST a multipart body with one `file` part.
    pub async fn upload(&self, path: &str, filename: &str, data: &[u8]) -> (u16, Value) {
        let form =
            reqwest::multipart::Form::new().part("file", reqwest::multipart::Part::bytes(data.to_vec()).file_name(filename.to_string()));
        let r = self.req(reqwest::Method::POST, path).multipart(form).send().await.unwrap();
        let s = r.status().as_u16();
        (s, r.json().await.unwrap_or(Value::Null))
    }

    pub async fn get(&self, path: &str) -> (u16, Value) {
        let r = self.req(reqwest::Method::GET, path).send().await.unwrap();
        let s = r.status().as_u16();
        (s, r.json().await.unwrap_or(Value::Null))
    }

    pub async fn get_bytes(&self, path: &str) -> (u16, Vec<u8>) {
        let r = self.req(reqwest::Method::GET, path).send().await.unwrap();
        let s = r.status().as_u16();
        (s, r.bytes().await.unwrap().to_vec())
    }

    pub async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self.req(reqwest::Method::POST, path).json(&body).send().await.unwrap();
        let s = r.status().as_u16();
        (s, r.json().await.unwrap_or(Value::Null))
    }

    pub async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self.req(reqwest::Method::PUT, path).json(&body).send().await.unwrap();
        let s = r.status().as_u16();
        (s, r.json().await.unwrap_or(Value::Null))
    }

    pub async fn delete(&self, path: &str) -> (u16, Value) {
        let r = self.req(reqwest::Method::DELETE, path).send().await.unwrap();
        let s = r.status().as_u16();
        (s, r.json().await.unwrap_or(Value::Null))
    }

    /// POST that must succeed; returns the JSON body.
    pub async fn ok_post(&self, path: &str, body: Value) -> Value {
        let (s, v) = self.post(path, body.clone()).await;
        assert!((200..300).contains(&s), "POST {path} {body} -> {s} {v}");
        v
    }

    pub async fn ok_put(&self, path: &str, body: Value) -> Value {
        let (s, v) = self.put(path, body.clone()).await;
        assert!((200..300).contains(&s), "PUT {path} {body} -> {s} {v}");
        v
    }

    pub async fn ok_get(&self, path: &str) -> Value {
        let (s, v) = self.get(path).await;
        assert!((200..300).contains(&s), "GET {path} -> {s} {v}");
        v
    }
}

pub struct GitOut {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run git with an isolated environment.
pub async fn git(dir: &Path, args: &[&str]) -> GitOut {
    git_env(dir, args, &[]).await
}

pub async fn git_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> GitOut {
    // async: the server under test shares this (single-threaded) runtime
    let mut c = tokio::process::Command::new("git");
    c.current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Ada")
        .env("GIT_AUTHOR_EMAIL", "ada@example.com")
        .env("GIT_COMMITTER_NAME", "Ada")
        .env("GIT_COMMITTER_EMAIL", "ada@example.com")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        // git 3's default is SHA-256, a project's is SHA-1
        .env("GIT_DEFAULT_HASH", "sha1")
        .env("HOME", dir);
    for (k, v) in env {
        c.env(k, v);
    }
    let out = c.output().await.unwrap();
    GitOut {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into(),
        stderr: String::from_utf8_lossy(&out.stderr).into(),
    }
}

pub fn must(o: GitOut) -> String {
    assert!(o.ok, "git failed: {}\n{}", o.stdout, o.stderr);
    o.stdout.trim().to_string()
}

/// A local repo with two commits on `main`.
/// Write `file` (creating its folders) and commit it in the work tree `dir`.
pub async fn commit_file(dir: &Path, file: &str, content: &str, msg: &str) {
    if let Some(parent) = Path::new(file).parent() {
        std::fs::create_dir_all(dir.join(parent)).unwrap();
    }
    std::fs::write(dir.join(file), content).unwrap();
    must(git(dir, &["add", file]).await);
    must(git(dir, &["commit", "-q", "-m", msg]).await);
}

/// Write `files` (path, content; creating their folders) in the work tree
/// `dir`, commit them as `msg` and push that to `branch` of `path` as `user`,
/// then wait for what the push queued.
pub async fn push_files(srv: &TestServer, dir: &Path, user: &str, path: &str, branch: &str, files: &[(&str, &str)], msg: &str) {
    for (p, c) in files {
        let f = dir.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, c).unwrap();
    }
    must(git(dir, &["add", "-A"]).await);
    must(git(dir, &["commit", "-q", "-m", msg]).await);
    must(git(dir, &["push", "-q", &srv.http_url(user, path), &format!("HEAD:refs/heads/{branch}")]).await);
    wait_jobs(&srv.state).await;
}

pub async fn seed_repo(dir: &Path) {
    seed_repo_as(dir, "sha1").await
}

/// `seed_repo` in a repo of that object format (`sha1` or `sha256`).
pub async fn seed_repo_as(dir: &Path, object_format: &str) {
    must(git(dir, &["init", "-q", "-b", "main", &format!("--object-format={object_format}")]).await);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("README.md"), "# Demo\n\nSee [the code](src/main.rs).\n").unwrap();
    std::fs::write(dir.join("src/main.rs"), "fn main() {\n    println!(\"hello\");\n}\n").unwrap();
    must(git(dir, &["add", "."]).await);
    must(git(dir, &["commit", "-q", "-m", "initial commit"]).await);
    std::fs::write(dir.join("src/main.rs"), "fn main() {\n    println!(\"hello, world\");\n}\n").unwrap();
    must(git(dir, &["commit", "-q", "-am", "greet the world"]).await);
}
/// A SHA-256 project named `sha` of `owner`, and a work dir `work` seeded
/// with a SHA-256 repository (not pushed): its id and full path.
pub async fn sha256_project(srv: &TestServer, owner: &Client, work: &str) -> (i64, String, PathBuf) {
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "sha", "object_format": "sha256" })).await;
    let dir = srv.work_dir(work);
    seed_repo_as(&dir, "sha256").await;
    (p["id"].as_i64().unwrap(), p["full_path"].as_str().unwrap().to_string(), dir)
}

/// A new repository in `work` whose `main` gets the workflow `ci`
/// (`.forgust/workflows/ci.yml`), pushed to `path` as olivia.
pub async fn push_ci(srv: &TestServer, work: &Path, path: &str, ci: &str, object_format: &str) {
    must(git(work, &["init", "-q", "-b", "main", &format!("--object-format={object_format}")]).await);
    std::fs::create_dir_all(work.join(".forgust/workflows")).unwrap();
    std::fs::write(work.join(".forgust/workflows/ci.yml"), ci).unwrap();
    must(git(work, &["add", "."]).await);
    must(git(work, &["commit", "-q", "-m", "add ci"]).await);
    must(git(work, &["push", "-q", &srv.http_url("olivia", path), "main"]).await);
    wait_jobs(&srv.state).await;
}

/// A project named `app` and a runner made for it in the UI:
/// (project id, runner id, its token, for `ScriptedRunner::start`).
pub async fn project_runner(owner: &Client, description: &str) -> (i64, i64, String) {
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    let project = p["id"].as_i64().unwrap();
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": description })).await;
    (project, r["id"].as_i64().unwrap(), r["token"].as_str().unwrap().to_owned())
}

/// Poll `f` until it gives a value; panics after `timeout`.
pub async fn eventually<T, F: std::future::Future<Output = Option<T>>>(what: &str, timeout: Duration, mut f: impl FnMut() -> F) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = f().await {
            return v;
        }
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Org `acme` → subgroup `platform` → project `api`, created by `owner`.
pub async fn org_project(owner: &Client) -> (i64, i64, i64) {
    let org = owner.ok_post("/api/v1/groups", json!({ "name": "Acme", "path": "acme" })).await;
    let sub = owner.ok_post("/api/v1/groups", json!({ "name": "Platform", "path": "platform", "parent_id": org["id"] })).await;
    let proj = owner.ok_post("/api/v1/projects", json!({ "name": "API", "path": "api", "namespace_id": sub["id"] })).await;
    (org["id"].as_i64().unwrap(), sub["id"].as_i64().unwrap(), proj["id"].as_i64().unwrap())
}

pub fn has(cmd: &str) -> bool {
    Command::new(cmd).arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Wait until the post-receive job for the latest push has run.
pub async fn wait_jobs(state: &AppState) {
    // up to 30 s: a full parallel suite slows the job queue down
    for _ in 0..600 {
        let left: Result<i64, _> = sqlx::query_scalar(
            "SELECT count(*) FROM graphile_worker._private_jobs WHERE (attempts = 0 AND run_at <= now()) OR locked_at IS NOT NULL",
        )
        .fetch_one(&state.db)
        .await;
        // no answer (the pool is busy) isn't "none left"
        if matches!(left, Ok(0)) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Where a response redirects to ("" when it does not).
pub fn location(r: &reqwest::Response) -> String {
    r.headers().get("location").map(|l| l.to_str().unwrap().to_string()).unwrap_or_default()
}

pub fn totp_code(secret: &str) -> String {
    totp_code_at(secret, 0)
}

/// The code `ahead` seconds from now (the server accepts the next step too).
pub fn totp_code_at(secret: &str, ahead: u64) -> String {
    let secret = totp_rs::Secret::try_from_base32(secret).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    totp_rs::Builder::new().with_secret(secret).build().unwrap().generate(now + ahead).to_string()
}

/// The password step of a sign-in with two-factor authentication: its challenge.
pub async fn challenge(srv: &TestServer, username: &str) -> String {
    let v = Client::new(&srv.base).login(username, &password(username)).await;
    assert_eq!(v["two_factor_required"], true, "{v}");
    v["challenge"].as_str().unwrap().to_string()
}

/// An MCP client: JSON-RPC over `POST /api/v4/mcp`, with an optional bearer token.
pub struct Mcp {
    pub base: String,
    pub token: Option<String>,
    pub http: reqwest::Client,
}

impl Mcp {
    pub fn new(srv: &TestServer, token: Option<&str>) -> Mcp {
        Mcp { base: srv.base.clone(), token: token.map(str::to_string), http: reqwest::Client::new() }
    }

    pub async fn raw(&self, body: Value) -> reqwest::Response {
        self.raw_at("", body).await
    }

    /// `raw` at `/api/v4/mcp` and `query` (`?tools=code`).
    pub async fn raw_at(&self, query: &str, body: Value) -> reqwest::Response {
        let url = format!("{}/api/v4/mcp{query}", self.base);
        let mut r = self.http.post(url).header("accept", "application/json, text/event-stream").json(&body);
        if let Some(t) = &self.token {
            r = r.bearer_auth(t);
        }
        r.send().await.unwrap()
    }

    pub async fn rpc(&self, method: &str, params: Value) -> Value {
        self.rpc_at("", method, params).await
    }

    pub async fn rpc_at(&self, query: &str, method: &str, params: Value) -> Value {
        let r = self.raw_at(query, json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })).await;
        assert_eq!(r.status(), 200);
        let v: Value = r.json().await.unwrap();
        assert!(v.get("error").is_none(), "{method}: {v}");
        v["result"].clone()
    }

    /// A `tools/call` result: content, structuredContent, isError.
    pub async fn tool(&self, tool: &str, args: Value) -> Value {
        self.rpc("tools/call", json!({ "name": tool, "arguments": args })).await
    }

    /// (is_error, text)
    pub async fn call(&self, tool: &str, args: Value) -> (bool, String) {
        let r = self.tool(tool, args).await;
        (r["isError"] == true, r["content"][0]["text"].as_str().unwrap().to_string())
    }

    pub async fn ok(&self, tool: &str, args: Value) -> String {
        let (err, text) = self.call(tool, args.clone()).await;
        assert!(!err, "{tool} {args}: {text}");
        text
    }

    pub async fn tools(&self) -> Vec<String> {
        self.tools_at("").await
    }

    /// The tools listed at `query` (`?tools=code`).
    pub async fn tools_at(&self, query: &str) -> Vec<String> {
        self.rpc_at(query, "tools/list", json!({})).await["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }
}

/// The token of the `page` link in an email body.
pub fn link_token(body: &str, page: &str) -> String {
    let i = body.find(&format!("/{page}?token=")).unwrap_or_else(|| panic!("no {page} link in {body}"));
    body[i + page.len() + 8..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
}

/// The last email sent to `to`.
pub fn last_mail_to(srv: &TestServer, to: &str) -> Option<forgust_server::services::notify::Email> {
    srv.state.mailer.sent().into_iter().rev().find(|m| m.to.iter().any(|t| t == to))
}

/// A job log without its per-line timestamp prefixes, continued lines
/// joined, as the log view shows it.
pub fn plain_log(log: &str) -> String {
    forgust_runner_protocol::log::plain(log)
}

/// A gzipped tar layer of `files`: (path, content, mode).
#[allow(dead_code)]
pub fn tar_layer(files: &[(&str, &str, u32)]) -> Vec<u8> {
    use std::io::Write as _;
    let mut b = tar::Builder::new(Vec::new());
    for (path, content, mode) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(content.len() as u64);
        h.set_mode(*mode);
        h.set_cksum();
        b.append_data(&mut h, path, content.as_bytes()).unwrap();
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&b.into_inner().unwrap()).unwrap();
    gz.finish().unwrap()
}

/// Push an image of `layers` to the test server's registry as `user`, at
/// `name:tag`: its manifest's digest.
#[allow(dead_code)]
pub async fn push_image(base: &str, user: &str, name: &str, tag: &str, layers: &[Vec<u8>]) -> String {
    use sha2::{Digest, Sha256};
    let digest = |b: &[u8]| format!("sha256:{}", hex::encode(Sha256::digest(b)));
    let http = reqwest::Client::new();
    let t: Value = http
        .get(format!("{base}/jwt/auth"))
        .query(&[("service", "container_registry"), ("scope", &format!("repository:{name}:pull,push"))])
        .basic_auth(user, Some(password(user)))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = t["token"].as_str().unwrap().to_owned();
    let config = br#"{"architecture":"amd64","os":"linux","rootfs":{"type":"layers","diff_ids":[]}}"#.to_vec();
    let mut blobs = vec![config.clone()];
    blobs.extend(layers.iter().cloned());
    for b in &blobs {
        let r = http
            .post(format!("{base}/v2/{name}/blobs/uploads/?digest={}", digest(b)))
            .bearer_auth(&token)
            .body(b.clone())
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "blob: {}", r.status());
    }
    let manifest = serde_json::to_vec(&json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": { "mediaType": "application/vnd.oci.image.config.v1+json", "digest": digest(&config), "size": config.len() },
        "layers": layers.iter().map(|l| json!({
            "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip", "digest": digest(l), "size": l.len()
        })).collect::<Vec<_>>(),
    }))
    .unwrap();
    let r = http
        .put(format!("{base}/v2/{name}/manifests/{tag}"))
        .bearer_auth(&token)
        .header("content-type", "application/vnd.oci.image.manifest.v1+json")
        .body(manifest.clone())
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "manifest: {}", r.status());
    digest(&manifest)
}

/// A zip of these files (path, content), as `git archive` writes it.
pub async fn zip_of(dir: &std::path::Path, files: &[(&str, &str)]) -> Vec<u8> {
    must(git(dir, &["init", "-q", "-b", "main"]).await);
    for (path, content) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    must(git(dir, &["add", "."]).await);
    must(git(dir, &["commit", "-q", "-m", "site"]).await);
    let out =
        tokio::process::Command::new("git").args(["-C", dir.to_str().unwrap(), "archive", "--format=zip", "HEAD"]).output().await.unwrap();
    assert!(out.status.success());
    out.stdout
}
