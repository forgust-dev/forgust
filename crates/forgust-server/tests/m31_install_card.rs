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
    assert_eq!((tool["verified"].as_bool(), tool["read"].as_bool(), tool["added"].as_bool()), (Some(true), Some(true), Some(false)));
    assert!(tool["reason"].is_null(), "{tool}");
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
    // PyPI's files come from its Index API, whose changes (a file yanked) its ETag does not
    // cover: asked whole
    assert_eq!(etags, ["\"c1\"", "\"n1\""], "{again:?}");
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
    assert_eq!((card["hidden"][0]["name"].as_str(), card["hidden"][0]["reason"].as_str()), (Some("tool"), Some("failing")));
    assert_eq!(Client::new(&srv.base).ok_get(&path).await["hidden"], json!([]));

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
    // someone else's: hidden until a Maintainer shows it; deprecated or missing: never shown
    let tool = &card["hidden"][0];
    assert_eq!((tool["name"].as_str(), tool["reason"].as_str()), (Some("tool"), Some("elsewhere")), "{card}");
    assert_eq!(tool["addresses"], json!(["github.com/someone/else"]));
    let why: Vec<(&str, &str)> =
        card["unconfirmed"].as_array().unwrap().iter().map(|u| (u["name"].as_str().unwrap(), u["reason"].as_str().unwrap())).collect();
    assert_eq!(why, [("@acme/widget", "deprecated"), ("pytool", "missing")]);
    assert_eq!(card["unconfirmed"][0]["message"], "use @acme/widget2");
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
    // hidden from visitors until a Maintainer shows it
    let pytool = &card["hidden"][0];
    assert_eq!((pytool["command"].as_str(), pytool["reason"].as_str()), (Some("uv add pytool"), Some("no_address")));
    assert_eq!((pytool["registry"].as_str(), pytool["url"].as_str()), (Some("PyPI"), Some("https://pypi.org/project/pytool/")));
    assert_eq!((pytool["verified"].as_bool(), pytool["read"].as_bool()), (Some(false), Some(true)));
    assert!(card["incomplete"].is_null(), "{card}");
    let visitor = Client::new(&srv.base);
    let seen = visitor.ok_get(&path).await;
    assert_eq!((seen["unconfirmed"].clone(), seen["hidden"].clone(), seen["incomplete"].clone()), (json!([]), json!([]), Value::Null));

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

/// A Maintainer adds a package the README does not name: shown at once, unverified, then
/// verified once its registry says it is this project's; someone else's shown unverified, one
/// its registry lacks not at all; kept across pushes, taken back. Not on a private project.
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
    let line = |card: &Value, name: &str| card["lines"].as_array().unwrap().iter().find(|l| l["name"] == name).cloned();
    let card = owner.ok_get(&path).await;
    assert_eq!(card["editable"], true);
    let visitor = Client::new(&srv.base);
    assert_eq!(visitor.ok_get(&path).await["editable"], false);

    // on the card at once, unverified while its registry has not answered; then verified
    let card = owner.ok_put(&format!("{path}/added"), add("tool-util", true)).await;
    let util = line(&card, "tool-util").expect("shown at once");
    // unverified while crates.io has not answered (the worker may already have asked)
    assert_eq!(util["read"], false);
    if util["verified"] == false {
        assert_eq!(util["reason"], "pending", "{util}");
    }
    wait_jobs(&srv.state).await;
    let all = ["cargo install tool", "npm install @acme/widget", "uv add pytool", "cargo add tool-util"];
    let card = owner.ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), all, "{card}");
    assert_eq!((card["lines"][3]["added"].as_bool(), card["lines"][0]["added"].as_bool()), (Some(true), Some(false)));
    assert_eq!((card["lines"][3]["verified"].as_bool(), card["lines"][3]["version"].as_str()), (Some(true), Some("1.0.0")));
    assert_eq!(commands(&visitor.ok_get(&path).await["lines"]), all);

    // someone else's package: their word, shown unverified to everyone, saying where it leads
    owner.ok_put(&format!("{path}/added"), add("stranger", true)).await;
    wait_jobs(&srv.state).await;
    let with_stranger = [&all[..], &["cargo add stranger"]].concat();
    let card = visitor.ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), with_stranger, "{card}");
    let stranger = line(&card, "stranger").unwrap();
    assert_eq!((stranger["verified"].as_bool(), stranger["reason"].as_str()), (Some(false), Some("elsewhere")));
    assert_eq!(stranger["addresses"], json!(["github.com/someone/else"]));
    assert!(stranger["via"].is_null(), "{stranger}");

    // one its registry does not have (anyone could take the name): never shown, its Maintainers told why
    owner.ok_put(&format!("{path}/added"), add("ghost", true)).await;
    wait_jobs(&srv.state).await;
    let card = owner.ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), with_stranger);
    let ghost = card["unconfirmed"].as_array().unwrap().iter().find(|u| u["name"] == "ghost").unwrap().clone();
    assert_eq!((ghost["reason"].as_str(), ghost["added"].as_bool()), (Some("missing"), Some(true)));
    assert_eq!(commands(&visitor.ok_get(&path).await["lines"]), with_stranger);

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
    assert_eq!(commands(&owner.ok_get(&path).await["lines"]), with_stranger);

    // one the README names too: still read from it once taken back
    let card =
        owner.ok_put(&format!("{path}/added"), json!({ "ecosystem": "cargo", "name": "tool", "usage": "command", "added": true })).await;
    assert_eq!((card["lines"][0]["command"].as_str(), card["lines"][0]["added"].as_bool()), (Some("cargo install tool"), Some(true)));
    assert_eq!(card["lines"][0]["read"], true);
    let card =
        owner.ok_put(&format!("{path}/added"), json!({ "ecosystem": "cargo", "name": "tool", "usage": "command", "added": false })).await;
    assert_eq!(commands(&card["lines"]), with_stranger);
    assert_eq!(card["lines"][0]["added"], false);

    // a name no registry can have, someone who is not a Maintainer: refused
    assert_eq!(owner.put(&format!("{path}/added"), add("not a name", true)).await.0, 400);
    let rita = srv.user("rita", false).await;
    assert_eq!(rita.put(&format!("{path}/added"), add("rita-tool", true)).await.0, 403);

    // taken back, and traced
    owner.ok_put(&format!("{path}/added"), add("stranger", false)).await;
    let card = owner.ok_put(&format!("{path}/added"), add("tool-util", false)).await;
    assert_eq!(commands(&card["lines"]), &all[..3]);
    assert_eq!(srv.audit_events("install_package_added").await.len(), 4);
    let removed = srv.audit_events("install_package_removed").await;
    assert_eq!(removed.len(), 3);
    assert!(removed.iter().any(|r| r.2["name"] == "tool-util"));

    // not on a private project's card
    let private = push_tools(&srv, &owner, "secret", "private").await;
    let (status, _) = owner.put(&format!("/api/v1/projects/{private}/install/added"), add("tool-util", true)).await;
    assert_eq!(status, 400);
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{private}/install")).await["editable"], false);
}

/// A command read that its registry does not verify: hidden from visitors until its Maintainers
/// show it, then "not verified"; hidden again. One its registry deprecated never shows.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn commands_read_maintainers_show(pool: sqlx::PgPool) {
    let (registry, url) = Registry::start().await;
    let srv = server(pool, &url).await;
    let owner = srv.user("olivia", false).await;
    registry.confirm_all(&format!("{}/olivia/tools", srv.base));
    // PyPI names no address, npm's is deprecated
    registry.set("/pypi/pytool/json", 200, json!({ "info": { "version": "0.3" } }), "\"p2\"");
    registry.set("/@acme%2fwidget/latest", 200, json!({ "version": "2.0.1", "deprecated": "gone" }), "\"n2\"");
    let id = push_tools(&srv, &owner, "tools", "public").await;
    wait_jobs(&srv.state).await;
    let path = format!("/api/v1/projects/{id}/install");
    let card = owner.ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), ["cargo install tool"], "{card}");
    assert_eq!(commands(&card["hidden"]), ["uv add pytool"]);
    assert_eq!(commands(&card["unconfirmed"]), ["npm install @acme/widget"]);

    let show = |name: &str, eco: &str, shown: bool| json!({ "ecosystem": eco, "name": name, "hidden": !shown });
    owner.ok_put(&format!("{path}/hidden"), show("pytool", "pypi", true)).await;
    let card = Client::new(&srv.base).ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), ["cargo install tool", "uv add pytool"], "{card}");
    let pytool = &card["lines"][1];
    assert_eq!(
        (pytool["verified"].as_bool(), pytool["reason"].as_str(), pytool["added"].as_bool(), pytool["version"].as_str()),
        (Some(false), Some("no_address"), Some(false), Some("0.3"))
    );
    // their word does not use up what they may add by hand
    assert_eq!(forgust_db::install::added_count(&srv.state.db, id).await.unwrap(), 0);
    // the deprecated one: shown on nobody's word
    owner.ok_put(&format!("{path}/hidden"), show("@acme/widget", "npm", true)).await;
    assert_eq!(commands(&owner.ok_get(&path).await["unconfirmed"]), ["npm install @acme/widget"]);

    // hidden again
    let card = owner.ok_put(&format!("{path}/hidden"), show("pytool", "pypi", false)).await;
    assert_eq!((commands(&card["lines"]), commands(&card["hidden"])), (vec!["cargo install tool"], vec!["uv add pytool"]));
    assert_eq!(commands(&Client::new(&srv.base).ok_get(&path).await["lines"]), ["cargo install tool"]);
}

/// An instance that asks no registry, with registries of its own: the commands install from
/// them, hidden from visitors until a Maintainer shows them, then "not verified".
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn registries_not_asked_and_of_the_instance(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        // tests/common asks no registry
        c.install_card.cargo_registry = "corp".into();
        c.install_card.cargo_page = "https://cargo.corp.example/crates/{name}".into();
        c.install_card.npm_registry = "https://npm.corp.example/".into();
        c.install_card.pypi_index = "https://pypi.corp.example/simple/".into();
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let id = push_tools(&srv, &owner, "tools", "public").await;
    wait_jobs(&srv.state).await;
    let path = format!("/api/v1/projects/{id}/install");
    let card = owner.ok_get(&path).await;
    assert_eq!((card["lines"].clone(), card["unconfirmed"].clone()), (json!([]), json!([])), "{card}");
    assert_eq!(
        commands(&card["hidden"]),
        [
            "cargo install --registry corp tool",
            "npm install --registry https://npm.corp.example/ @acme/widget",
            "uv add --default-index https://pypi.corp.example/simple/ pytool"
        ]
    );
    let h = card["hidden"].as_array().unwrap();
    assert!(h.iter().all(|l| l["reason"] == "not_asked" && l["verified"] == false), "{card}");
    assert_eq!((h[0]["registry"].as_str(), h[0]["url"].as_str()), (Some("corp"), Some("https://cargo.corp.example/crates/tool")));
    assert_eq!((h[1]["registry"].as_str(), h[1]["url"].clone()), (Some("npm.corp.example"), Value::Null));
    assert_eq!(Client::new(&srv.base).ok_get(&path).await["lines"], json!([]));

    // shown: to visitors, unverified, waiting for nothing
    owner.ok_put(&format!("{path}/hidden"), json!({ "ecosystem": "cargo", "name": "tool", "hidden": false })).await;
    wait_jobs(&srv.state).await;
    let card = Client::new(&srv.base).ok_get(&path).await;
    assert_eq!(commands(&card["lines"]), ["cargo install --registry corp tool"], "{card}");
    let tool = &card["lines"][0];
    assert_eq!(
        (tool["verified"].as_bool(), tool["reason"].as_str(), tool["version"].clone()),
        (Some(false), Some("not_asked"), Value::Null)
    );
    let asked: i64 = sqlx::query_scalar("SELECT count(*) FROM registry_answers").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(asked, 0);
}

/// An answer this server can no longer read is asked for whole (no ETag), and read again.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_answer_no_longer_read_is_asked_again(pool: sqlx::PgPool) {
    let (registry, url) = Registry::start().await;
    let srv = server(pool, &url).await;
    let owner = srv.user("olivia", false).await;
    registry.confirm_all(&format!("{}/olivia/tools", srv.base));
    let id = push_tools(&srv, &owner, "tools", "public").await;
    wait_jobs(&srv.state).await;
    let path = format!("/api/v1/projects/{id}/install");
    sqlx::query("UPDATE registry_answers SET unusable = '{\"from\": \"an older Forgust\"}' WHERE name = 'tool'")
        .execute(&srv.state.db)
        .await
        .unwrap();
    assert!(!commands(&owner.ok_get(&path).await["lines"]).contains(&"cargo install tool"));
    age_answers(&srv).await;
    let before = registry.asked().len();
    owner.ok_get(&path).await;
    wait_jobs(&srv.state).await;
    let again: Vec<Asked> = registry.asked().into_iter().skip(before).collect();
    let tool = again.iter().find(|a| a.path == "/api/v1/crates/tool").unwrap();
    assert!(tool.etag.is_none(), "{again:?}");
    assert!(again.iter().any(|a| a.path == "/@acme%2fwidget/latest" && a.etag.is_some()), "{again:?}");
    assert_eq!(commands(&owner.ok_get(&path).await["lines"])[0], "cargo install tool");
}

/// Maintainers adding packages at the same moment: each added, none refused.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn packages_added_at_once(pool: sqlx::PgPool) {
    let (registry, url) = Registry::start().await;
    let srv = server(pool, &url).await;
    let owner = srv.user("olivia", false).await;
    let at = format!("{}/olivia/tools", srv.base);
    registry.confirm_all(&at);
    let names = ["one", "two", "three", "four", "five", "six"];
    // each the project's on crates.io: the worker answering while they are added shows them all the same
    for n in names {
        let answer = json!({ "crate": { "max_stable_version": "1.0.0", "repository": at }, "versions": [{ "yanked": false }] });
        registry.set(&format!("/api/v1/crates/{n}"), 200, answer, "\"x\"");
    }
    let id = push_tools(&srv, &owner, "tools", "public").await;
    wait_jobs(&srv.state).await;
    let path = format!("/api/v1/projects/{id}/install/added");
    let add = |name: &str| json!({ "ecosystem": "cargo", "name": name, "usage": "library", "added": true });
    let puts = names.iter().map(|n| owner.put(&path, add(n)));
    let done = futures::future::join_all(puts).await;
    assert!(done.iter().all(|(status, _)| *status == 200), "{done:?}");
    wait_jobs(&srv.state).await;
    let card = owner.ok_get(&format!("/api/v1/projects/{id}/install")).await;
    let added: Vec<&str> =
        card["lines"].as_array().unwrap().iter().filter(|l| l["read"] == false).map(|l| l["name"].as_str().unwrap()).collect();
    assert_eq!(added.len(), names.len(), "{card}");
    assert!(names.iter().all(|n| added.contains(n)), "{card}");
}
