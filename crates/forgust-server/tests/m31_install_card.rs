//! The Install card of a public project's Overview: the commands that install its packages,
//! read from its default branch, each shown while its registry (a stand-in for crates.io, npm
//! and PyPI here) says the package is this project's. Nothing is asked about a private
//! project's packages, nor while Admin > Settings has the card off.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use common::*;
use serde_json::{Value, json};

/// A request the registry got.
#[derive(Clone, Debug)]
struct Asked {
    path: String,
    agent: String,
    etag: Option<String>,
}

/// What a path answers: its status, its body and its ETag.
type Answers = HashMap<String, (u16, Value, String)>;

/// crates.io, npm and PyPI at one address: each path answers what the test set, with its
/// ETag (304 when a client sends it back); 404 otherwise.
#[derive(Clone, Default)]
struct Registry {
    answers: Arc<Mutex<Answers>>,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl Registry {
    async fn start() -> (Registry, String) {
        let r = Registry::default();
        let state = r.clone();
        let app = axum::Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            let r = state.clone();
            async move {
                let header = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
                // as sent: a scoped npm name's slash stays escaped
                let path = uri.path().to_string();
                r.asked.lock().unwrap().push(Asked {
                    path: path.clone(),
                    agent: header("user-agent").unwrap_or_default(),
                    etag: header("if-none-match"),
                });
                let answer = r.answers.lock().unwrap().get(&path).cloned();
                match answer {
                    Some((200, _, etag)) if header("if-none-match") == Some(etag.clone()) => StatusCode::NOT_MODIFIED.into_response(),
                    Some((status, body, etag)) => {
                        (StatusCode::from_u16(status).unwrap(), [("etag", etag)], axum::Json(body)).into_response()
                    }
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (r, format!("http://{addr}"))
    }

    fn set(&self, path: &str, status: u16, body: Value, etag: &str) {
        self.answers.lock().unwrap().insert(path.to_string(), (status, body, etag.to_string()));
    }

    fn forget(&self, path: &str) {
        self.answers.lock().unwrap().remove(path);
    }

    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }

    /// The three packages of [`push_tools`], each leading to `at`; PyPI's without `releases`
    /// (it means to drop them): its Index API lists the files.
    fn confirm_all(&self, at: &str) {
        self.set(
            "/api/v1/crates/tool",
            200,
            json!({ "crate": { "max_stable_version": "1.2.0", "repository": at }, "versions": [{ "yanked": false }] }),
            "\"c1\"",
        );
        self.set(
            "/@acme%2fwidget/latest",
            200,
            json!({ "name": "@acme/widget", "version": "2.0.0", "repository": { "type": "git", "url": format!("git+{at}.git") } }),
            "\"n1\"",
        );
        self.set("/pypi/pytool/json", 200, json!({ "info": { "version": "0.3", "project_urls": { "Source": at } } }), "\"p1\"");
        self.set("/simple/pytool/", 200, json!({ "files": [{ "filename": "pytool-0.3.tar.gz", "yanked": false }] }), "\"s1\"");
    }
}

/// A server whose three registries are `url`.
async fn server(pool: sqlx::PgPool, url: &str) -> TestServer {
    let url = url.to_string();
    TestServer::start_with(pool, move |c| {
        c.install_card.crates_io_url = url.clone();
        c.install_card.npm_url = url.clone();
        c.install_card.pypi_url = url;
    })
    .await
}

/// Olivia's project `path`, its default branch with a crate, an npm package and a Python
/// package, and a README that installs each: its id.
async fn push_tools(srv: &TestServer, owner: &Client, path: &str, visibility: &str) -> i64 {
    let id =
        owner.ok_post("/api/v1/projects", json!({ "name": path, "path": path, "visibility": visibility })).await["id"].as_i64().unwrap();
    let work = srv.work_dir(path);
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (file, text) in [
        ("README.md", "# Tools\n\n    cargo install tool\n    npm install @acme/widget\n    pip install pytool\n"),
        ("crates/tool/Cargo.toml", "[package]\nname = \"tool\"\nversion = \"1.2.0\"\n"),
        ("crates/tool/src/main.rs", "fn main() {}\n"),
        ("packages/widget/package.json", r#"{ "name": "@acme/widget", "version": "2.0.0", "main": "index.js" }"#),
        ("packages/widget/index.js", "module.exports = {};\n"),
        ("python/pytool/pyproject.toml", "[project]\nname = \"pytool\"\nversion = \"0.3\"\n"),
    ] {
        let file = work.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "tools"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", &format!("olivia/{path}")), "main"]).await);
    id
}

fn commands(lines: &Value) -> Vec<&str> {
    lines.as_array().unwrap().iter().map(|l| l["command"].as_str().unwrap()).collect()
}

/// Every answer a day and more old: the next visit asks again.
async fn age_answers(srv: &TestServer) {
    sqlx::query("UPDATE registry_answers SET answered_at = now() - interval '2 days', tried_at = now() - interval '2 days'")
        .execute(&srv.state.db)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn commands_their_registry_confirms(pool: sqlx::PgPool) {
    let (registry, url) = Registry::start().await;
    let srv = server(pool, &url).await;
    let owner = srv.user("olivia", false).await;
    registry.confirm_all(&format!("{}/olivia/tools", srv.base));
    let id = push_tools(&srv, &owner, "tools", "public").await;
    wait_jobs(&srv.state).await;

    // a visitor signed out sees them, each with its registry's page and version
    let visitor = Client::new(&srv.base);
    let card = visitor.ok_get(&format!("/api/v1/projects/{id}/install")).await;
    assert_eq!(commands(&card["lines"]), ["cargo install tool", "npm install @acme/widget", "uv add pytool"], "{card}");
    let tool = &card["lines"][0];
    assert_eq!((tool["registry"].as_str(), tool["url"].as_str()), (Some("crates.io"), Some("https://crates.io/crates/tool")));
    assert_eq!((tool["version"].as_str(), tool["usage"].as_str(), tool["via"].as_str()), (Some("1.2.0"), Some("command"), Some("project")));
    assert!(tool["address"].is_null(), "{tool}");
    assert_eq!(card["lines"][1]["url"], "https://www.npmjs.com/package/@acme/widget");
    assert_eq!((card["lines"][2]["registry"].as_str(), card["lines"][2]["version"].as_str()), (Some("PyPI"), Some("0.3")));
    assert_eq!(card["hidden"], json!([]));

    // each asked once, as Forgust; a scoped npm name with its slash escaped
    let asked = registry.asked();
    let mut paths: Vec<&str> = asked.iter().map(|a| a.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["/@acme%2fwidget/latest", "/api/v1/crates/tool", "/pypi/pytool/json", "/simple/pytool/"]);
    assert!(asked.iter().all(|a| a.agent.starts_with("Forgust/") && a.etag.is_none()), "{asked:?}");

    // a Maintainer hides one: gone for everyone else, still listed for Maintainers, traced
    let hide = |hidden: bool| json!({ "ecosystem": "npm", "name": "@acme/widget", "hidden": hidden });
    let path = format!("/api/v1/projects/{id}/install");
    let card = owner.ok_put(&format!("{path}/hidden"), hide(true)).await;
    assert_eq!(commands(&card["lines"]), ["cargo install tool", "uv add pytool"], "{card}");
    assert_eq!(commands(&card["hidden"]), ["npm install @acme/widget"]);
    assert_eq!(commands(&owner.ok_get(&path).await["hidden"]), ["npm install @acme/widget"]);
    let card = visitor.ok_get(&path).await;
    assert_eq!((commands(&card["lines"]), card["hidden"].clone()), (vec!["cargo install tool", "uv add pytool"], json!([])));
    let rita = srv.user("rita", false).await;
    assert_eq!(rita.ok_get(&path).await["hidden"], json!([]));
    assert_eq!(rita.put(&format!("{path}/hidden"), hide(false)).await.0, 403);
    let events = srv.audit_events("install_line_hidden").await;
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].1, events[0].2["name"].as_str()), (Some(id), Some("@acme/widget")));
    // only the card's own commands
    let (status, _) = owner.put(&format!("{path}/hidden"), json!({ "ecosystem": "npm", "name": "left-pad", "hidden": true })).await;
    assert_eq!(status, 400);

    // shown again
    let card = owner.ok_put(&format!("{path}/hidden"), hide(false)).await;
    assert_eq!(commands(&card["lines"]), ["cargo install tool", "npm install @acme/widget", "uv add pytool"]);
    assert_eq!(card["hidden"], json!([]));
    assert_eq!(srv.audit_events("install_line_shown").await.len(), 1);
}

/// The package named like the project comes first, wherever its folder is: a long card shows
/// it before it is opened.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_package_named_like_the_project_first(pool: sqlx::PgPool) {
    let (registry, url) = Registry::start().await;
    let srv = server(pool, &url).await;
    let owner = srv.user("olivia", false).await;
    registry.confirm_all(&format!("{}/olivia/widget", srv.base));
    let id = push_tools(&srv, &owner, "widget", "public").await;
    wait_jobs(&srv.state).await;
    let card = Client::new(&srv.base).ok_get(&format!("/api/v1/projects/{id}/install")).await;
    assert_eq!(commands(&card["lines"]), ["npm install @acme/widget", "cargo install tool", "uv add pytool"], "{card}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_the_registries_say_later(pool: sqlx::PgPool) {
    let (registry, url) = Registry::start().await;
    let srv = server(pool, &url).await;
    let owner = srv.user("olivia", false).await;
    let at = format!("{}/olivia/tools", srv.base);
    registry.confirm_all(&at);
    let id = push_tools(&srv, &owner, "tools", "public").await;
    wait_jobs(&srv.state).await;
    let path = format!("/api/v1/projects/{id}/install");
    let all = ["cargo install tool", "npm install @acme/widget", "uv add pytool"];
    assert_eq!(commands(&owner.ok_get(&path).await["lines"]), all);

    // a day later a visit asks again, with the answers' ETags: nothing changed
    age_answers(&srv).await;
    let before = registry.asked().len();
    assert_eq!(commands(&owner.ok_get(&path).await["lines"]), all);
    wait_jobs(&srv.state).await;
    let again: Vec<Asked> = registry.asked().into_iter().skip(before).collect();
    let mut etags: Vec<&str> = again.iter().filter_map(|a| a.etag.as_deref()).collect();
    etags.sort();
    assert_eq!(etags, ["\"c1\"", "\"n1\"", "\"p1\""], "{again:?}");
    let fresh: i64 = sqlx::query_scalar("SELECT count(*) FROM registry_answers WHERE answered_at > now() - interval '1 hour'")
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(fresh, 3);

    // crates.io fails: the command shows its last answer for 7 days
    registry.set("/api/v1/crates/tool", 500, json!({}), "\"c2\"");
    age_answers(&srv).await;
    owner.ok_get(&path).await;
    wait_jobs(&srv.state).await;
    assert_eq!(commands(&owner.ok_get(&path).await["lines"]), all);
    sqlx::query("UPDATE registry_answers SET failing_since = now() - interval '8 days' WHERE name = 'tool'")
        .execute(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(commands(&owner.ok_get(&path).await["lines"]), ["npm install @acme/widget", "uv add pytool"]);
    // its Maintainers are told why, visitors nothing
    let card = owner.ok_get(&path).await;
    assert_eq!((card["unconfirmed"][0]["name"].as_str(), card["unconfirmed"][0]["reason"].as_str()), (Some("tool"), Some("failing")));
    assert!(card["unconfirmed"][0]["since"].is_string(), "{card}");
    assert_eq!(Client::new(&srv.base).ok_get(&path).await["unconfirmed"], json!([]));

    // the crate now leads to another repository: not this project's, unless it was imported from there
    registry.set(
        "/api/v1/crates/tool",
        200,
        json!({ "crate": { "max_version": "2.0.0", "repository": "https://github.com/someone/else" }, "versions": [{ "yanked": false }] }),
        "\"c3\"",
    );
    // npm's is deprecated, PyPI has it no more
    registry.set(
        "/@acme%2fwidget/latest",
        200,
        json!({ "version": "2.0.1", "repository": at, "deprecated": "use @acme/widget2" }),
        "\"n2\"",
    );
    registry.forget("/pypi/pytool/json");
    age_answers(&srv).await;
    owner.ok_get(&path).await;
    wait_jobs(&srv.state).await;
    let card = owner.ok_get(&path).await;
    assert_eq!(card["lines"], json!([]));
    let why: Vec<(&str, &str)> =
        card["unconfirmed"].as_array().unwrap().iter().map(|u| (u["name"].as_str().unwrap(), u["reason"].as_str().unwrap())).collect();
    assert_eq!(why, [("tool", "elsewhere"), ("@acme/widget", "deprecated"), ("pytool", "missing")]);
    assert_eq!(card["unconfirmed"][0]["addresses"], json!(["github.com/someone/else"]));
    assert_eq!(card["unconfirmed"][1]["message"], "use @acme/widget2");
    let failing: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT failing_since FROM registry_answers WHERE name = 'tool'").fetch_one(&srv.state.db).await.unwrap();
    assert!(failing.is_none(), "an answer ends the failures");

    let ns: i64 = sqlx::query_scalar("SELECT namespace_id FROM projects WHERE id = $1").bind(id).fetch_one(&srv.state.db).await.unwrap();
    let olivia = srv.user_id("olivia").await;
    let import: i64 = sqlx::query_scalar(
        "INSERT INTO imports (user_id, source, base_url, target_namespace_id, status) VALUES ($1, 'github', 'https://github.com', $2, 'finished') RETURNING id",
    )
    .bind(olivia)
    .bind(ns)
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO import_projects (import_id, source_id, source_path, target_path, project_id, status) VALUES ($1, 'someone/else', 'someone/else', 'tools', $2, 'finished')")
        .bind(import)
        .bind(id)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let card = owner.ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), ["cargo install tool"], "{card}");
    let tool = &card["lines"][0];
    assert_eq!(
        (tool["via"].as_str(), tool["address"].as_str(), tool["version"].as_str()),
        (Some("import"), Some("github.com/someone/else"), Some("2.0.0"))
    );

    // or the address its pull mirror follows, shown without what the URL could carry (a URL is
    // stored without credentials; this one slipped some in)
    sqlx::query("INSERT INTO project_mirrors (project_id, direction, url, enabled) VALUES ($1, 'pull', 'https://bot:s3cret@git.example.org/Team/tool.git', false)")
        .bind(id)
        .execute(&srv.state.db)
        .await
        .unwrap();
    registry.set(
        "/api/v1/crates/tool",
        200,
        json!({ "crate": { "max_version": "2.1.0", "repository": "https://git.example.org/team/tool" }, "versions": [{ "yanked": false }] }),
        "\"c4\"",
    );
    age_answers(&srv).await;
    owner.ok_get(&path).await;
    wait_jobs(&srv.state).await;
    let card = owner.ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), ["cargo install tool"], "{card}");
    let tool = &card["lines"][0];
    assert_eq!(
        (tool["via"].as_str(), tool["address"].as_str(), tool["version"].as_str()),
        // as the mirror writes it: the registry's lower case still confirms it
        (Some("mirror"), Some("git.example.org/Team/tool"), Some("2.1.0"))
    );
    assert!(!card.to_string().contains("s3cret"), "{card}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn nothing_asked_about_what_is_not_public(pool: sqlx::PgPool) {
    let (registry, url) = Registry::start().await;
    let srv = server(pool, &url).await;
    let owner = srv.user("olivia", false).await;
    let admin = srv.user("root", true).await;
    registry.confirm_all(&format!("{}/olivia/tools", srv.base));
    let id = push_tools(&srv, &owner, "tools", "private").await;
    let path = format!("/api/v1/projects/{id}/install");
    wait_jobs(&srv.state).await;
    assert_eq!(owner.ok_get(&path).await["lines"], json!([]));
    wait_jobs(&srv.state).await;
    assert!(registry.asked().is_empty(), "{:?}", registry.asked());
    assert_eq!(Client::new(&srv.base).get(&path).await.0, 404);

    // made public: read and asked about
    owner.ok_put(&format!("/api/v1/projects/{id}"), json!({ "name": "tools", "description": "", "visibility": "public" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(commands(&owner.ok_get(&path).await["lines"]).len(), 3);
    let asked = registry.asked().len();
    assert_eq!(asked, 4);

    // the card off in Admin > Settings: nothing shown, nothing asked
    let mut settings = admin.ok_get("/api/v1/admin/settings").await;
    assert_eq!(settings["install_card_enabled"], true);
    settings["install_card_enabled"] = json!(false);
    admin.ok_put("/api/v1/admin/settings", settings.clone()).await;
    age_answers(&srv).await;
    assert_eq!(owner.ok_get(&path).await["lines"], json!([]));
    wait_jobs(&srv.state).await;
    assert_eq!(registry.asked().len(), asked);

    // on again, then private while a question was waiting: it asks nothing
    settings["install_card_enabled"] = json!(true);
    admin.ok_put("/api/v1/admin/settings", settings).await;
    owner.ok_put(&format!("/api/v1/projects/{id}"), json!({ "name": "tools", "description": "", "visibility": "private" })).await;
    let mut conn = srv.state.db.acquire().await.unwrap();
    srv.state.jobs.enqueue(&mut conn, forgust_server::jobs::AskRegistries { project_id: id }.request()).await.unwrap();
    drop(conn);
    wait_jobs(&srv.state).await;
    assert_eq!(registry.asked().len(), asked);
    assert_eq!(owner.ok_get(&path).await["lines"], json!([]));
}

/// What a Maintainer is told of the commands the card leaves out, and of a read cut short:
/// visitors are told nothing.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_maintainers_are_told(pool: sqlx::PgPool) {
    let (registry, url) = Registry::start().await;
    let srv = server(pool, &url).await;
    let owner = srv.user("olivia", false).await;
    registry.confirm_all(&format!("{}/olivia/tools", srv.base));
    // PyPI has the package, but names no address
    // (its `project_url` is PyPI's own page of it, as PyPI always says)
    registry.set(
        "/pypi/pytool/json",
        200,
        json!({ "info": { "version": "0.3", "project_url": "https://pypi.org/project/pytool/" } }),
        "\"p2\"",
    );
    let id = push_tools(&srv, &owner, "tools", "public").await;
    wait_jobs(&srv.state).await;
    let path = format!("/api/v1/projects/{id}/install");
    let card = owner.ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), ["cargo install tool", "npm install @acme/widget"], "{card}");
    let pytool = &card["unconfirmed"][0];
    assert_eq!((pytool["command"].as_str(), pytool["reason"].as_str()), (Some("uv add pytool"), Some("no_address")));
    assert_eq!((pytool["registry"].as_str(), pytool["url"].as_str()), (Some("PyPI"), Some("https://pypi.org/project/pytool/")));
    assert!(card["incomplete"].is_null(), "{card}");
    let visitor = Client::new(&srv.base);
    let seen = visitor.ok_get(&path).await;
    assert_eq!((seen["unconfirmed"].clone(), seen["incomplete"].clone()), (json!([]), Value::Null));

    // a README over 4 MiB: nothing is read, and the Maintainer is told why
    let work = srv.work_dir("tools");
    std::fs::write(work.join("README.md"), format!("# Tools\n\n    cargo install tool\n{}", "x".repeat(5 << 20))).unwrap();
    must(git(&work, &["commit", "-qam", "a long readme"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "olivia/tools"), "main"]).await);
    wait_jobs(&srv.state).await;
    let card = owner.ok_get(&path).await;
    assert_eq!((card["lines"].clone(), card["incomplete"].as_str()), (json!([]), Some("a file too large")), "{card}");
    assert!(visitor.ok_get(&path).await["incomplete"].is_null());
}

/// A Maintainer adds a package the README does not name: shown once its registry says it is
/// this project's, kept across pushes, taken back. Not on a private project.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn packages_added_by_hand(pool: sqlx::PgPool) {
    let (registry, url) = Registry::start().await;
    let srv = server(pool, &url).await;
    let owner = srv.user("olivia", false).await;
    let at = format!("{}/olivia/tools", srv.base);
    registry.confirm_all(&at);
    let crate_at = |repository: &str| json!({ "crate": { "max_stable_version": "1.0.0", "repository": repository }, "versions": [{ "yanked": false }] });
    registry.set("/api/v1/crates/tool-util", 200, crate_at(&at), "\"u1\"");
    registry.set("/api/v1/crates/stranger", 200, crate_at("https://github.com/someone/else"), "\"x1\"");
    let id = push_tools(&srv, &owner, "tools", "public").await;
    wait_jobs(&srv.state).await;
    let path = format!("/api/v1/projects/{id}/install");
    let add = |name: &str, added: bool| json!({ "ecosystem": "cargo", "name": name, "usage": "library", "added": added });
    let card = owner.ok_get(&path).await;
    assert_eq!(card["editable"], true);
    assert_eq!(Client::new(&srv.base).ok_get(&path).await["editable"], false);

    // pending until its registry answers, then on the card for everyone
    let card = owner.ok_put(&format!("{path}/added"), add("tool-util", true)).await;
    assert!(card["unconfirmed"].as_array().unwrap().iter().any(|u| u["name"] == "tool-util" && u["added"] == true), "{card}");
    wait_jobs(&srv.state).await;
    let all = ["cargo install tool", "npm install @acme/widget", "uv add pytool", "cargo add tool-util"];
    let card = owner.ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), all, "{card}");
    assert_eq!((card["lines"][3]["added"].as_bool(), card["lines"][0]["added"].as_bool()), (Some(true), Some(false)));
    let visitor = Client::new(&srv.base);
    assert_eq!(commands(&visitor.ok_get(&path).await["lines"]), all);

    // someone else's package: not shown, and its Maintainers told why
    owner.ok_put(&format!("{path}/added"), add("stranger", true)).await;
    wait_jobs(&srv.state).await;
    let card = owner.ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), all);
    let stranger = card["unconfirmed"].as_array().unwrap().iter().find(|u| u["name"] == "stranger").unwrap().clone();
    assert_eq!((stranger["reason"].as_str(), stranger["added"].as_bool()), (Some("elsewhere"), Some(true)));
    assert_eq!(commands(&visitor.ok_get(&path).await["lines"]), all);

    // a push reads the default branch again: what was added stays
    let work = srv.work_dir("tools");
    std::fs::write(
        work.join("README.md"),
        "# Tools\n\n    cargo install tool\n    npm install @acme/widget\n    pip install pytool\n\nMore soon.\n",
    )
    .unwrap();
    must(git(&work, &["commit", "-qam", "more soon"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "olivia/tools"), "main"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(commands(&owner.ok_get(&path).await["lines"]), all);

    // one the README names too: still read from it once taken back
    let card =
        owner.ok_put(&format!("{path}/added"), json!({ "ecosystem": "cargo", "name": "tool", "usage": "command", "added": true })).await;
    assert_eq!((card["lines"][0]["command"].as_str(), card["lines"][0]["added"].as_bool()), (Some("cargo install tool"), Some(true)));
    let card =
        owner.ok_put(&format!("{path}/added"), json!({ "ecosystem": "cargo", "name": "tool", "usage": "command", "added": false })).await;
    assert_eq!(commands(&card["lines"]), all);
    assert_eq!(card["lines"][0]["added"], false);

    // a name no registry can have, someone who is not a Maintainer: refused
    assert_eq!(owner.put(&format!("{path}/added"), add("not a name", true)).await.0, 400);
    let rita = srv.user("rita", false).await;
    assert_eq!(rita.put(&format!("{path}/added"), add("rita-tool", true)).await.0, 403);

    // taken back, and traced
    let card = owner.ok_put(&format!("{path}/added"), add("tool-util", false)).await;
    assert_eq!(commands(&card["lines"]), &all[..3]);
    assert_eq!(srv.audit_events("install_package_added").await.len(), 3);
    let removed = srv.audit_events("install_package_removed").await;
    assert_eq!(removed.len(), 2);
    assert!(removed.iter().any(|r| r.2["name"] == "tool-util"));

    // not on a private project's card
    let private = push_tools(&srv, &owner, "secret", "private").await;
    let (status, _) = owner.put(&format!("/api/v1/projects/{private}/install/added"), add("tool-util", true)).await;
    assert_eq!(status, 400);
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{private}/install")).await["editable"], false);
}
